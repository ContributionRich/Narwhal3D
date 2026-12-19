// SPDX-License-Identifier: GPL-3.0-or-later

//! Exact table-bundle attachments owned by existing history payloads (#690, OURS policy).
//!
//! Attaches opaque versioned openNURBS table-archive entries (table kind, UUID,
//! slot index, archive family, exact bytes, optional UTF-8 reference metadata)
//! onto existing `(history, payload)` IDs without creating a second history or
//! altering `master_store` capture semantics. Rust validates bounds, spans,
//! uniqueness, UTF-8 metadata, and lifetime; SDK encoding remains in C++.

use crate::{HISTORY_REGISTRY, history, master_store};
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

pub const ABI_VERSION: u32 = 1;
/// Serialized header record size (see `narwhal_history_table_bundles.h`).
pub const HEADER_SIZE: usize = 40;
/// Serialized per-entry fixed prefix size; exact bytes and ref metadata follow.
pub const ENTRY_PREFIX_SIZE: usize = 56;

pub const TABLE_KIND_LAYER: u32 = 1;
pub const TABLE_KIND_GROUP: u32 = 2;
pub const TABLE_KIND_MATERIAL: u32 = 3;
pub const TABLE_KIND_LINETYPE: u32 = 4;
pub const TABLE_KIND_DIMSTYLE: u32 = 5;
pub const TABLE_KIND_RENDER_CONTENT: u32 = 6;
pub const TABLE_KIND_EMBEDDED_FILE: u32 = 7;
pub const TABLE_KIND_INSTANCE_DEF: u32 = 8;
pub const TABLE_KIND_HATCH_PATTERN: u32 = 9;
pub const TABLE_KIND_TEXTURE_MAPPING: u32 = 10;
pub const TABLE_KIND_SECTION_STYLE: u32 = 11;
pub const TABLE_KIND_DOCUMENT_SETTINGS: u32 = 12;
pub const TABLE_KIND_DOCUMENT_USER_TEXT: u32 = 13;
const MAX_TABLE_KIND: u32 = TABLE_KIND_DOCUMENT_USER_TEXT;

pub const FLAG_DELETED: u32 = 1;

pub use crate::binding_restore_delta::STALE;
pub use crate::history::{HISTORY_UNKNOWN, PAYLOAD_UNKNOWN};
/// `acquire_v1`: payload has no attached table bundle.
pub const NO_BUNDLES: i32 = 12;
/// Closing/drain in progress; caller must retain and retry, never free.
pub const BUSY: i32 = 15;

// OURS: bounded process-wide and per-bundle admission limits.
const MAX_BUNDLE_ENTRIES: u64 = 100_000;
const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
const MAX_BUNDLE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TOTAL_BUNDLES: u64 = 200_000;
const MAX_TOTAL_BUNDLE_BYTES: usize = 1024 * 1024 * 1024;
const MAX_BUNDLE_LEASES: usize = 65_536;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TableBundleEntryV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub table_kind: u32,
    pub archive_family: u32,
    pub index: u32,
    pub flags: u32,
    pub uuid: [u8; 16],
    pub bytes: *const u8,
    pub bytes_len: u64,
    pub ref_metadata: *const u8,
    pub ref_metadata_len: u64,
}

// SAFETY: plain C-layout descriptor; pointers are borrowed for the attach call only.
unsafe impl Send for TableBundleEntryV1 {}
unsafe impl Sync for TableBundleEntryV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TableBundleAttachV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub history: u64,
    pub payload: u64,
    pub entries: *const TableBundleEntryV1,
    pub entry_count: u64,
    pub entries_byte_len: u64,
}

// SAFETY: plain C-layout descriptor; pointers are borrowed for the attach call only.
unsafe impl Send for TableBundleAttachV1 {}
unsafe impl Sync for TableBundleAttachV1 {}

const ATTACH_SIZE: u32 = std::mem::size_of::<TableBundleAttachV1>() as u32;
const ENTRY_SIZE: u32 = std::mem::size_of::<TableBundleEntryV1>() as u32;

const _: () = {
    assert!(ATTACH_SIZE == 48);
    assert!(ENTRY_SIZE == 72);
};

static LIVE_BUNDLES: AtomicU64 = AtomicU64::new(0);
static LIVE_BUNDLE_BYTES: AtomicUsize = AtomicUsize::new(0);
static FREED_BUNDLES: AtomicU64 = AtomicU64::new(0);
static DOUBLE_FREES: AtomicU64 = AtomicU64::new(0);
static BUDGET_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

struct BudgetReservation {
    bytes: usize,
    armed: bool,
}

impl BudgetReservation {
    fn acquire(bytes: usize) -> Result<Self, i32> {
        let _guard = BUDGET_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .map_err(|_| master_store::POISONED)?;
        let live_count = LIVE_BUNDLES.load(Ordering::Relaxed);
        if live_count >= MAX_TOTAL_BUNDLES {
            return Err(master_store::LIMIT);
        }
        let live_bytes = LIVE_BUNDLE_BYTES.load(Ordering::Relaxed);
        if live_bytes
            .checked_add(bytes)
            .is_none_or(|total| total > MAX_TOTAL_BUNDLE_BYTES)
        {
            return Err(master_store::LIMIT);
        }
        LIVE_BUNDLES.fetch_add(1, Ordering::Relaxed);
        LIVE_BUNDLE_BYTES.fetch_add(bytes, Ordering::Relaxed);
        Ok(Self { bytes, armed: true })
    }

    fn disarm(mut self) -> usize {
        self.armed = false;
        self.bytes
    }
}

impl Drop for BudgetReservation {
    fn drop(&mut self) {
        if self.armed {
            LIVE_BUNDLES.fetch_sub(1, Ordering::Relaxed);
            LIVE_BUNDLE_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
        }
    }
}

#[derive(Debug)]
pub(crate) struct BundleInner {
    history: u64,
    payload: u64,
    entry_count: u64,
    entries_bytes: Box<[u8]>,
    total_bytes: usize,
    closing: AtomicBool,
    dropped: AtomicBool,
}

impl BundleInner {
    fn from_reservation(
        history: u64,
        payload: u64,
        entry_count: u64,
        entries_bytes: Vec<u8>,
        reservation: BudgetReservation,
    ) -> Arc<Self> {
        let total_bytes = reservation.disarm();
        Arc::new(Self {
            history,
            payload,
            entry_count,
            entries_bytes: entries_bytes.into_boxed_slice(),
            total_bytes,
            closing: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        })
    }

    #[cfg(test)]
    fn new(history: u64, payload: u64, entry_count: u64, entries_bytes: Vec<u8>) -> Arc<Self> {
        let total_bytes = HEADER_SIZE + entries_bytes.len();
        LIVE_BUNDLES.fetch_add(1, Ordering::Relaxed);
        LIVE_BUNDLE_BYTES.fetch_add(total_bytes, Ordering::Relaxed);
        Arc::new(Self {
            history,
            payload,
            entry_count,
            entries_bytes: entries_bytes.into_boxed_slice(),
            total_bytes,
            closing: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
        })
    }
}

impl Drop for BundleInner {
    fn drop(&mut self) {
        if self.dropped.swap(true, Ordering::AcqRel) {
            DOUBLE_FREES.fetch_add(1, Ordering::Relaxed);
            return;
        }
        LIVE_BUNDLES.fetch_sub(1, Ordering::Relaxed);
        LIVE_BUNDLE_BYTES.fetch_sub(self.total_bytes, Ordering::Relaxed);
        FREED_BUNDLES.fetch_add(1, Ordering::Relaxed);
    }
}

/// Per-`History` owned table-bundle attachments.
#[derive(Default)]
pub(crate) struct TableBundleMap {
    bundles: HashMap<u64, Arc<BundleInner>>,
    /// Payloads whose attached bundle was already released at `reap` while still
    /// waiting in `History::garbage`; prevents re-entering history without `T`.
    retired: HashSet<u64>,
    closing: bool,
}

impl TableBundleMap {
    pub(crate) fn insert(&mut self, payload: u64, bundle: Arc<BundleInner>) -> Result<(), i32> {
        if self.closing {
            return Err(BUSY);
        }
        if self.retired.contains(&payload) {
            return Err(STALE);
        }
        if self.bundles.contains_key(&payload) {
            return Err(master_store::EXISTS);
        }
        self.bundles.insert(payload, bundle);
        Ok(())
    }

    pub(crate) fn get(&self, payload: u64) -> Result<&Arc<BundleInner>, i32> {
        if self.closing {
            return Err(BUSY);
        }
        self.bundles.get(&payload).ok_or(NO_BUNDLES)
    }

    pub(crate) fn is_retired(&self, payload: u64) -> bool {
        self.retired.contains(&payload)
    }

    /// Release the history's ownership of `payload`'s bundle when `payload` leaves
    /// all records and escaped leases. Active read-leases keep their own `Arc`
    /// pins alive until drained via `release_v1`.
    pub(crate) fn release(&mut self, payload: u64) -> bool {
        if let Some(bundle) = self.bundles.remove(&payload) {
            bundle.closing.store(true, Ordering::Release);
            self.retired.insert(payload);
            true
        } else {
            false
        }
    }

    /// Remove `payload`'s retired marker once `drop_payload` or `ack_garbage`
    /// deletes `payload` from the history.
    pub(crate) fn forget(&mut self, payload: u64) {
        self.release(payload);
        self.retired.remove(&payload);
    }

    /// Begin closing: rejects new attachments/acquisitions, retains any bundles
    /// that still have active read-leases (returning `Err(BUSY)` on `try_drain`),
    /// and frees unleased bundles once all leases drain.
    pub(crate) fn begin_close(&mut self) {
        self.closing = true;
        for bundle in self.bundles.values() {
            bundle.closing.store(true, Ordering::Release);
        }
    }

    /// Attempt to drain bundles during close. Bundles with no active external
    /// read-leases are freed; if any bundle still has active read-leases
    /// (`Arc::strong_count > 1`), it is retained and `Err(BUSY)` is returned so
    /// callers retry rather than freeing underneath active readers.
    #[cfg(test)]
    pub(crate) fn try_drain(&mut self) -> Result<usize, i32> {
        self.begin_close();
        let mut busy = false;
        let mut freed = 0usize;
        self.bundles.retain(|_, bundle| {
            if Arc::strong_count(bundle) > 1 {
                busy = true;
                true
            } else {
                freed += 1;
                false
            }
        });
        if busy { Err(BUSY) } else { Ok(freed) }
    }

    /// Called by `Registry::execute Close` after removing the history from the
    /// active registry: marks every bundle closing and drops history's `Arc`
    /// references. Unleased bundles free immediately; bundles with open
    /// read-leases survive in `BUNDLE_LEASES` until `release_v1` drains them.
    pub(crate) fn close_all(mut self) {
        self.begin_close();
        self.bundles.clear();
        self.retired.clear();
    }
}

struct Lease {
    bundle: Arc<BundleInner>,
}

struct LeaseStore {
    next_token: u64,
    leases: HashMap<u64, Lease>,
}

static BUNDLE_LEASES: OnceLock<Mutex<LeaseStore>> = OnceLock::new();

fn leases() -> Result<std::sync::MutexGuard<'static, LeaseStore>, i32> {
    BUNDLE_LEASES
        .get_or_init(|| {
            Mutex::new(LeaseStore {
                next_token: 1,
                leases: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| master_store::POISONED)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// A nonempty span must be non-null, aligned for `T`, and fit in memory without
/// wrapping past `isize::MAX`.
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

fn entries_span_len(request: &TableBundleAttachV1) -> Result<usize, i32> {
    let Some(byte_len) = request.entry_count.checked_mul(ENTRY_SIZE as u64) else {
        return Err(master_store::LIMIT);
    };
    if byte_len != request.entries_byte_len {
        return Err(master_store::INVALID);
    }
    if request.entry_count > MAX_BUNDLE_ENTRIES {
        return Err(master_store::LIMIT);
    }
    let Ok(count) = usize::try_from(request.entry_count) else {
        return Err(master_store::LIMIT);
    };
    if !span_is_valid(request.entries, count) {
        return Err(master_store::INVALID);
    }
    Ok(count)
}

fn validate_and_size_entries(request: &TableBundleAttachV1, count: usize) -> Result<usize, i32> {
    let mut seen_uuids: HashSet<(u32, [u8; 16])> = HashSet::with_capacity(count);
    let mut seen_indices: HashSet<(u32, u32)> = HashSet::with_capacity(count);
    let mut total_size: u64 = HEADER_SIZE as u64;

    for i in 0..count {
        // SAFETY: `entries` span was validated for `count` aligned entries above.
        let entry_ptr = unsafe { request.entries.add(i) };
        // Read ABI header unaligned first before trusting the full record layout.
        // SAFETY: `entry_ptr` points to a valid readable `TableBundleEntryV1`.
        let (abi_version, record_size) = unsafe {
            (
                std::ptr::read_unaligned(entry_ptr.cast::<u32>()),
                std::ptr::read_unaligned(entry_ptr.cast::<u32>().add(1)),
            )
        };
        if abi_version != ABI_VERSION || record_size != ENTRY_SIZE {
            return Err(master_store::INVALID);
        }
        // SAFETY: aligned, non-null, within validated `entries` span.
        let entry = unsafe { std::ptr::read(entry_ptr) };
        if entry.table_kind == 0 || entry.table_kind > MAX_TABLE_KIND {
            return Err(master_store::INVALID);
        }
        if entry.archive_family == 0 {
            return Err(master_store::INVALID);
        }
        if (entry.flags & !FLAG_DELETED) != 0 {
            return Err(master_store::INVALID);
        }
        if entry.uuid == [0u8; 16] {
            return Err(master_store::INVALID);
        }
        if !seen_uuids.insert((entry.table_kind, entry.uuid)) {
            return Err(master_store::INVALID);
        }
        if !seen_indices.insert((entry.table_kind, entry.index)) {
            return Err(master_store::INVALID);
        }
        if entry.bytes_len > MAX_ENTRY_BYTES || entry.ref_metadata_len > MAX_METADATA_BYTES {
            return Err(master_store::LIMIT);
        }
        if (entry.flags & FLAG_DELETED) != 0 && entry.bytes_len != 0 {
            return Err(master_store::INVALID);
        }
        let Ok(bytes_len) = usize::try_from(entry.bytes_len) else {
            return Err(master_store::LIMIT);
        };
        let Ok(meta_len) = usize::try_from(entry.ref_metadata_len) else {
            return Err(master_store::LIMIT);
        };
        if !span_is_valid(entry.bytes, bytes_len) || !span_is_valid(entry.ref_metadata, meta_len) {
            return Err(master_store::INVALID);
        }
        let record_len_u64 = (ENTRY_PREFIX_SIZE as u64)
            .checked_add(entry.bytes_len)
            .and_then(|n| n.checked_add(entry.ref_metadata_len))
            .ok_or(master_store::LIMIT)?;
        if record_len_u64 > u32::MAX as u64 {
            return Err(master_store::LIMIT);
        }
        total_size = total_size
            .checked_add(record_len_u64)
            .filter(|n| *n <= MAX_BUNDLE_BYTES)
            .ok_or(master_store::LIMIT)?;

        if meta_len > 0 {
            // SAFETY: non-null, validated length within caller call borrow.
            let meta_slice = unsafe { std::slice::from_raw_parts(entry.ref_metadata, meta_len) };
            if std::str::from_utf8(meta_slice).is_err() {
                return Err(master_store::INVALID);
            }
        }
    }

    usize::try_from(total_size).map_err(|_| master_store::LIMIT)
}

fn serialize_entries(
    request: &TableBundleAttachV1,
    count: usize,
    entries_bytes_len: usize,
) -> Result<Vec<u8>, i32> {
    let mut entries_bytes = Vec::with_capacity(entries_bytes_len);

    for i in 0..count {
        // SAFETY: `entries` span and every entry field were validated in `validate_and_size_entries`.
        let entry = unsafe { std::ptr::read(request.entries.add(i)) };
        let bytes_len = entry.bytes_len as usize;
        let meta_len = entry.ref_metadata_len as usize;
        let record_len = ENTRY_PREFIX_SIZE + bytes_len + meta_len;

        let bytes_slice: &[u8] = if bytes_len == 0 {
            &[]
        } else {
            // SAFETY: non-null, validated length within caller call borrow.
            unsafe { std::slice::from_raw_parts(entry.bytes, bytes_len) }
        };
        let meta_slice: &[u8] = if meta_len == 0 {
            &[]
        } else {
            // SAFETY: non-null, validated length within caller call borrow.
            unsafe { std::slice::from_raw_parts(entry.ref_metadata, meta_len) }
        };

        put_u32(&mut entries_bytes, ABI_VERSION);
        put_u32(&mut entries_bytes, record_len as u32);
        put_u32(&mut entries_bytes, entry.table_kind);
        put_u32(&mut entries_bytes, entry.archive_family);
        put_u32(&mut entries_bytes, entry.index);
        put_u32(&mut entries_bytes, entry.flags);
        entries_bytes.extend_from_slice(&entry.uuid);
        put_u64(&mut entries_bytes, entry.bytes_len);
        put_u64(&mut entries_bytes, entry.ref_metadata_len);
        entries_bytes.extend_from_slice(bytes_slice);
        entries_bytes.extend_from_slice(meta_slice);
    }

    Ok(entries_bytes)
}

fn check_attach_target(h: &history::History, payload: u64) -> Result<(), i32> {
    if !h.payloads.contains_key(&payload) {
        return Err(history::PAYLOAD_UNKNOWN);
    }
    if h.table_bundles.closing {
        return Err(BUSY);
    }
    if h.table_bundles.is_retired(payload) {
        return Err(STALE);
    }
    if h.table_bundles.bundles.contains_key(&payload) {
        return Err(master_store::EXISTS);
    }
    Ok(())
}

fn attach(request: &TableBundleAttachV1) -> Result<(), i32> {
    if request.abi_version != ABI_VERSION || request.record_size != ATTACH_SIZE {
        return Err(master_store::INVALID);
    }
    let count = entries_span_len(request)?;
    let incoming_total = validate_and_size_entries(request, count)?;
    let entries_bytes_len = incoming_total - HEADER_SIZE;

    let registry = HISTORY_REGISTRY.get_or_init(|| Mutex::new(history::Registry::default()));
    // Precheck history/payload ownership before reserving or allocating large buffers.
    {
        let guard = registry.lock().map_err(|_| master_store::POISONED)?;
        let h = guard
            .histories
            .get(&request.history)
            .ok_or(history::HISTORY_UNKNOWN)?;
        check_attach_target(h, request.payload)?;
    }

    // Reserve global byte/count budget BEFORE allocating and copying archive data.
    let reservation = BudgetReservation::acquire(incoming_total)?;
    let entries_bytes = serialize_entries(request, count, entries_bytes_len)?;

    let mut guard = registry.lock().map_err(|_| master_store::POISONED)?;
    let h = guard
        .histories
        .get_mut(&request.history)
        .ok_or(history::HISTORY_UNKNOWN)?;
    check_attach_target(h, request.payload)?;

    let bundle = BundleInner::from_reservation(
        request.history,
        request.payload,
        request.entry_count,
        entries_bytes,
        reservation,
    );
    h.table_bundles.insert(request.payload, bundle)
}

fn acquire(history_id: u64, payload_id: u64) -> Result<u64, i32> {
    // Fixed lock order: HISTORY_REGISTRY -> BUNDLE_LEASES.
    let registry = HISTORY_REGISTRY.get_or_init(|| Mutex::new(history::Registry::default()));
    let guard = registry.lock().map_err(|_| master_store::POISONED)?;
    let h = guard
        .histories
        .get(&history_id)
        .ok_or(history::HISTORY_UNKNOWN)?;
    if h.table_bundles.closing {
        return Err(BUSY);
    }
    if !h.payloads.contains_key(&payload_id) {
        return Err(history::PAYLOAD_UNKNOWN);
    }
    let bundle = Arc::clone(h.table_bundles.get(payload_id)?);
    if bundle.closing.load(Ordering::Acquire) {
        return Err(BUSY);
    }

    let mut store = leases()?;
    if store.leases.len() >= MAX_BUNDLE_LEASES {
        return Err(master_store::LIMIT);
    }
    let mut token = store.next_token;
    while token == 0 || store.leases.contains_key(&token) {
        token = token.checked_add(1).ok_or(master_store::LIMIT)?;
    }
    store.next_token = token.checked_add(1).ok_or(master_store::LIMIT)?;
    store.leases.insert(token, Lease { bundle });
    Ok(token)
}

/// Process-wide live/freed bundle counters for tests and diagnostics.
pub fn bundle_stats() -> (u64, u64, u64) {
    (
        LIVE_BUNDLES.load(Ordering::Relaxed),
        FREED_BUNDLES.load(Ordering::Relaxed),
        DOUBLE_FREES.load(Ordering::Relaxed),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_history_table_bundles_abi() -> u32 {
    ABI_VERSION
}

/// Attach an immutable, versioned table bundle onto an existing `(history, payload)`
/// pair. Borrowed input buffers are validated and copied before returning; no caller
/// pointers are retained. Statuses: 0 OK, 3 INVALID, 4 EXISTS, 5 LIMIT, 7 PANIC,
/// 8 POISONED, 10 HISTORY_UNKNOWN, 11 PAYLOAD_UNKNOWN, 15 BUSY.
///
/// # Safety
/// `request` must address one aligned `TableBundleAttachV1`; when `entry_count > 0`,
/// `entries` must address `entry_count` aligned `TableBundleEntryV1` records and
/// each entry's non-zero `bytes`/`ref_metadata` pointers must be readable for their
/// stated lengths during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_history_table_bundles_attach_v1(
    request: *const TableBundleAttachV1,
) -> i32 {
    if request.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<TableBundleAttachV1>())
    {
        return master_store::INVALID;
    }
    // SAFETY: non-null, `read_unaligned` forms no typed reference.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != ATTACH_SIZE {
        return master_store::INVALID;
    }
    // SAFETY: non-null, aligned, and verified layout size above.
    let request_address = request as usize;
    let request = unsafe { std::ptr::read(request) };
    let count = match entries_span_len(&request) {
        Ok(c) => c,
        Err(status) => return status,
    };
    if count > 0 {
        let entries_bytes = count * (ENTRY_SIZE as usize);
        let req_end = request_address.saturating_add(ATTACH_SIZE as usize);
        let ent_addr = request.entries as usize;
        let ent_end = ent_addr.saturating_add(entries_bytes);
        if request_address < ent_end && ent_addr < req_end {
            return master_store::INVALID;
        }
    }
    match catch_unwind(AssertUnwindSafe(|| attach(&request))) {
        Ok(Ok(())) => master_store::OK,
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}

/// Acquire a read-lease token (`> 0`) for the table bundle attached to
/// `(history, payload)`. On any failure `*token` is untouched.
///
/// # Safety
/// `token` must address one aligned, writable `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_history_table_bundles_acquire_v1(
    history: u64,
    payload: u64,
    token: *mut u64,
) -> i32 {
    if token.is_null() || !(token as usize).is_multiple_of(std::mem::align_of::<u64>()) {
        return master_store::INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| acquire(history, payload))) {
        Ok(Ok(value)) => {
            // SAFETY: caller provided one aligned, exclusive writable u64.
            unsafe { *token = value };
            master_store::OK
        }
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}

/// Read the serialized table-bundle records for `token`. Returns required byte
/// length; copies only when `required <= capacity`. Insufficient capacity
/// (including `output == NULL && capacity == 0` length query) leaves `output`
/// byte-for-byte untouched. Unknown or released token -> `-1` (`-ABSENT`).
///
/// # Safety
/// `output` must address `capacity` writable bytes, or be NULL with `capacity == 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_history_table_bundles_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0) || !span_is_valid(output, capacity) {
        return -(master_store::INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Arc<BundleInner>, i32> {
        let store = leases()?;
        let lease = store.leases.get(&token).ok_or(master_store::ABSENT)?;
        Ok(Arc::clone(&lease.bundle))
    }));
    match result {
        Ok(Ok(bundle)) => {
            let Some(required) = HEADER_SIZE.checked_add(bundle.entries_bytes.len()) else {
                return -(master_store::LIMIT as i64);
            };
            if required > isize::MAX as usize {
                return -(master_store::LIMIT as i64);
            }
            if required <= capacity {
                let mut header = [0u8; HEADER_SIZE];
                header[0..4].copy_from_slice(&ABI_VERSION.to_le_bytes());
                header[4..8].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
                header[8..16].copy_from_slice(&token.to_le_bytes());
                header[16..24].copy_from_slice(&bundle.history.to_le_bytes());
                header[24..32].copy_from_slice(&bundle.payload.to_le_bytes());
                header[32..40].copy_from_slice(&bundle.entry_count.to_le_bytes());
                // SAFETY: `required <= capacity`, output span validated above and non-overlapping
                // with our private `header` stack buffer and `Arc` heap buffer.
                unsafe {
                    std::ptr::copy_nonoverlapping(header.as_ptr(), output, HEADER_SIZE);
                    if !bundle.entries_bytes.is_empty() {
                        std::ptr::copy_nonoverlapping(
                            bundle.entries_bytes.as_ptr(),
                            output.add(HEADER_SIZE),
                            bundle.entries_bytes.len(),
                        );
                    }
                }
            }
            required as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(master_store::PANIC as i64),
    }
}

/// Release read-lease `token` once. A second release or unknown token returns
/// `1` (`ABSENT`). When the last reference (history + leases) drains, the
/// underlying bundle is freed once.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_history_table_bundles_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let removed = {
            let mut store = leases()?;
            store.leases.remove(&token).ok_or(master_store::ABSENT)?
        };
        drop(removed);
        Ok(())
    })) {
        Ok(Ok(())) => master_store::OK,
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_close_and_drain_reports_busy_until_leases_release() {
        let mut map = TableBundleMap::default();
        let b = BundleInner::new(1, 2, 0, Vec::new());
        map.insert(2, Arc::clone(&b)).unwrap();
        let lease_hold = Arc::clone(&b);
        drop(b);

        assert_eq!(map.try_drain(), Err(BUSY));
        // Still retained and cannot attach/acquire while closing.
        assert_eq!(
            map.insert(3, BundleInner::new(1, 3, 0, Vec::new())),
            Err(BUSY)
        );
        assert_eq!(map.get(2).err(), Some(BUSY));

        drop(lease_hold);
        assert_eq!(map.try_drain(), Ok(1));
        assert_eq!(map.try_drain(), Ok(0));
    }
}
