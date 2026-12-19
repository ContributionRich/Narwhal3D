// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded generation-checked native exact-byte read leases (A1, OURS policy).
//!
//! Leases pin an immutable `Arc<master_store::Entry>` acquired under the
//! existing `master_store` mutex via `Store::acquire_read_lease_entry` (which
//! validates the bounded key, exact nonzero generation, remaining pinned-byte
//! budget, and stored SHA-256). Pinning and accounting happen under the mutexes
//! with a strict `REGISTRY -> STORE` lock order for final admission; metadata
//! inspection and byte-range reads happen outside both the store mutex and the
//! lease table mutex against the pinned `Arc<Entry>`.
//!
//! Ownership and lifetime:
//! - Tokens are nonzero `u64` values packing a 28-bit monotonic lease
//!   generation tag, a 20-bit per-registry tag, and a 16-bit slot index;
//!   releasing a lease kills that token permanently and tokens are rejected by
//!   any other `ReadLeaseRegistry` instance.
//! - Open leases and aggregate pinned bytes (`data_len + recipe_len` of open
//!   lease tokens) are strictly bounded (`LIMIT`). Synchronous `info` and
//!   `read_range` calls briefly retain a transient `Arc<Entry>` clone outside
//!   the locks for the duration of the non-blocking copy.
//! - `close` advances the lifecycle epoch and transitions the facility to
//!   closing (rejecting new acquisitions with `CLOSED`, including in-flight
//!   acquisitions spanning a close/reopen) and returns `BUSY` while leases
//!   remain open without freeing them; once the last lease is released, or on
//!   `close` when idle, slot storage drains cleanly (`OK`).
//! - Leases never decode geometry, never modify live object bindings, and never
//!   own Undo history captures.

use crate::master_store::{
    self, ABSENT, Entry, GENERATION_MISMATCH, INVALID, LIMIT, OK, PANIC, POISONED,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub const ABI_VERSION: u32 = 1;

/// `close` or `reopen` refused while one or more read leases remain open.
pub const BUSY: i32 = 15;
/// `acquire` refused because the read-lease facility is closing, closed, or
/// an in-flight acquisition spanned a close/reopen transition.
pub const CLOSED: i32 = 16;

pub const PART_DATA: u32 = 0;
pub const PART_WRAPPER: u32 = 1;
pub const PART_RECIPE: u32 = 2;

// OURS: process-wide admission bounds for exact-byte read leases.
pub const DEFAULT_MAX_OPEN_LEASES: usize = 4096;
pub const DEFAULT_MAX_PINNED_BYTES: u64 = 512 * 1024 * 1024;

const SLOT_BITS: u32 = 16;
const REGISTRY_BITS: u32 = 20;
const TAG_SHIFT: u32 = SLOT_BITS + REGISTRY_BITS;
const MAX_SLOT_CAPACITY: usize = 1 << SLOT_BITS;
const SLOT_MASK: u64 = (1u64 << SLOT_BITS) - 1;
const REGISTRY_MASK: u64 = (1u64 << REGISTRY_BITS) - 1;
const MAX_TAG: u64 = (1u64 << (64 - TAG_SHIFT)) - 1;

static NEXT_REGISTRY_ID: AtomicU64 = AtomicU64::new(1);

fn allocate_registry_id() -> Result<u64, i32> {
    let raw = NEXT_REGISTRY_ID.fetch_add(1, Ordering::Relaxed);
    if raw == 0 || raw > REGISTRY_MASK {
        return Err(LIMIT);
    }
    Ok(raw)
}

/// v1 lease acquisition request. Begins with `abi_version`/`record_size`.
#[repr(C)]
pub struct MasterReadLeaseAcquireRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub expected_generation: u64,
    pub key: *const u8,
    pub key_len: u64,
}

// SAFETY: plain C ABI descriptor; the raw pointer is borrowed only for the
// duration of the `acquire_v1` call under caller length bounds.
unsafe impl Send for MasterReadLeaseAcquireRequestV1 {}
unsafe impl Sync for MasterReadLeaseAcquireRequestV1 {}

const ACQUIRE_REQUEST_SIZE: u32 = std::mem::size_of::<MasterReadLeaseAcquireRequestV1>() as u32;

/// v1 lease metadata snapshot. Caller sets `abi_version = 1` and
/// `record_size = sizeof(MasterReadLeaseInfoV1)` before calling `info_v1`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MasterReadLeaseInfoV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub generation: u64,
    pub data_len: u64,
    pub wrapper_len: u64,
    pub recipe_len: u64,
    pub sha256: [u8; 32],
    pub has_recipe: u32,
    pub reserved: u32,
}

const INFO_SIZE: u32 = std::mem::size_of::<MasterReadLeaseInfoV1>() as u32;

/// v1 checked byte-range read request. `reserved` must be 0.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MasterReadLeaseRangeRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub part: u32,
    pub reserved: u32,
    pub offset: u64,
    pub byte_len: u64,
}

const RANGE_REQUEST_SIZE: u32 = std::mem::size_of::<MasterReadLeaseRangeRequestV1>() as u32;

/// v1 read-lease pool accounting snapshot. Caller sets `abi_version = 1` and
/// `record_size = sizeof(MasterReadLeaseStatsV1)` before calling `stats_v1`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MasterReadLeaseStatsV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub open_leases: u64,
    pub pinned_bytes: u64,
    pub max_open_leases: u64,
    pub max_pinned_bytes: u64,
    pub closing: u32,
    pub reserved: u32,
}

const STATS_SIZE: u32 = std::mem::size_of::<MasterReadLeaseStatsV1>() as u32;

/// Safe Rust metadata view for an open exact-byte read lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseInfo {
    pub generation: u64,
    pub data_len: u64,
    pub wrapper_len: u64,
    pub recipe_len: u64,
    pub sha256: [u8; 32],
    pub has_recipe: bool,
}

/// Safe Rust accounting view for a `ReadLeaseRegistry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseStats {
    pub open_leases: u64,
    pub pinned_bytes: u64,
    pub max_open_leases: u64,
    pub max_pinned_bytes: u64,
    pub closing: bool,
}

struct LeaseSlot {
    tag: u64,
    entry: Option<Arc<Entry>>,
}

/// Bounded generation-checked registry of pinned `Arc<Entry>` read leases.
/// Tokens issued by one `ReadLeaseRegistry` are scoped to that registry and
/// rejected (`ABSENT`) by every other instance.
pub struct ReadLeaseRegistry {
    registry_id: u64,
    max_open_leases: usize,
    max_pinned_bytes: u64,
    open_leases: usize,
    pinned_bytes: u64,
    next_tag: u64,
    lifecycle_epoch: u64,
    closing: bool,
    slots: Vec<LeaseSlot>,
    free_slots: Vec<usize>,
}

impl Default for ReadLeaseRegistry {
    fn default() -> Self {
        // 0 marks an exhausted registry ID space so encode_token/decode_token
        // refuse acquisitions rather than aliasing an earlier registry.
        let registry_id = allocate_registry_id().unwrap_or(0);
        Self {
            registry_id,
            max_open_leases: DEFAULT_MAX_OPEN_LEASES,
            max_pinned_bytes: DEFAULT_MAX_PINNED_BYTES,
            open_leases: 0,
            pinned_bytes: 0,
            next_tag: 1,
            lifecycle_epoch: 1,
            closing: false,
            slots: Vec::new(),
            free_slots: Vec::new(),
        }
    }
}

fn encode_token(slot: usize, registry_id: u64, tag: u64) -> Option<u64> {
    if slot >= MAX_SLOT_CAPACITY
        || registry_id == 0
        || registry_id > REGISTRY_MASK
        || tag == 0
        || tag > MAX_TAG
    {
        return None;
    }
    Some((tag << TAG_SHIFT) | (registry_id << SLOT_BITS) | (slot as u64))
}

fn decode_token(token: u64, expected_registry_id: u64) -> Option<(usize, u64)> {
    if token == 0 || expected_registry_id == 0 {
        return None;
    }
    let tag = token >> TAG_SHIFT;
    let registry_id = (token >> SLOT_BITS) & REGISTRY_MASK;
    let slot = (token & SLOT_MASK) as usize;
    if tag == 0 || registry_id != expected_registry_id {
        return None;
    }
    Some((slot, tag))
}

fn entry_pinned_bytes(entry: &Entry) -> Result<u64, i32> {
    let data = entry.read_lease_data().len() as u64;
    let recipe = entry.read_lease_recipe().map_or(0, |r| r.len() as u64);
    data.checked_add(recipe).ok_or(LIMIT)
}

fn entry_info(entry: &Entry) -> LeaseInfo {
    let recipe_len = entry.read_lease_recipe().map_or(0, |r| r.len() as u64);
    LeaseInfo {
        generation: entry.read_lease_generation(),
        data_len: entry.read_lease_data().len() as u64,
        wrapper_len: entry.read_lease_wrapper().len() as u64,
        recipe_len,
        sha256: *entry.read_lease_sha256(),
        has_recipe: entry.read_lease_recipe().is_some(),
    }
}

fn select_part(entry: &Entry, part: u32) -> Result<&[u8], i32> {
    match part {
        PART_DATA => Ok(entry.read_lease_data()),
        PART_WRAPPER => Ok(entry.read_lease_wrapper().as_bytes()),
        PART_RECIPE => entry.read_lease_recipe().map(str::as_bytes).ok_or(ABSENT),
        _ => Err(INVALID),
    }
}

fn slice_entry_range(entry: &Entry, part: u32, offset: u64, byte_len: u64) -> Result<&[u8], i32> {
    let bytes = select_part(entry, part)?;
    let end = offset.checked_add(byte_len).ok_or(INVALID)?;
    if end > bytes.len() as u64 {
        return Err(INVALID);
    }
    let start = usize::try_from(offset).map_err(|_| INVALID)?;
    let end = usize::try_from(end).map_err(|_| INVALID)?;
    bytes.get(start..end).ok_or(INVALID)
}

impl ReadLeaseRegistry {
    /// Create a new registry with the default process-wide bounds.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a registry with explicit positive admission limits.
    pub fn with_limits(max_open_leases: usize, max_pinned_bytes: u64) -> Result<Self, i32> {
        if max_open_leases == 0 || max_open_leases > MAX_SLOT_CAPACITY || max_pinned_bytes == 0 {
            return Err(INVALID);
        }
        let registry_id = allocate_registry_id()?;
        Ok(Self {
            registry_id,
            max_open_leases,
            max_pinned_bytes,
            open_leases: 0,
            pinned_bytes: 0,
            next_tag: 1,
            lifecycle_epoch: 1,
            closing: false,
            slots: Vec::new(),
            free_slots: Vec::new(),
        })
    }

    fn remaining_budget(&self) -> Result<u64, i32> {
        if self.open_leases >= self.max_open_leases {
            return Err(LIMIT);
        }
        Ok(self.max_pinned_bytes.saturating_sub(self.pinned_bytes))
    }

    /// Pin an already-validated `Arc<Entry>` under this registry's budgets.
    fn pin_entry(&mut self, entry: Arc<Entry>) -> Result<u64, i32> {
        if self.closing {
            return Err(CLOSED);
        }
        if self.open_leases >= self.max_open_leases {
            return Err(LIMIT);
        }
        let charge = entry_pinned_bytes(&entry)?;
        let new_pinned = self
            .pinned_bytes
            .checked_add(charge)
            .filter(|n| *n <= self.max_pinned_bytes)
            .ok_or(LIMIT)?;
        let tag = self.next_tag;
        if tag > MAX_TAG {
            return Err(LIMIT);
        }
        let next_tag = tag.checked_add(1).ok_or(LIMIT)?;

        if let Some(slot_index) = self.free_slots.pop() {
            let token = encode_token(slot_index, self.registry_id, tag).ok_or(LIMIT)?;
            let slot = self.slots.get_mut(slot_index).ok_or(INVALID)?;
            slot.tag = tag;
            slot.entry = Some(entry);
            self.next_tag = next_tag;
            self.open_leases += 1;
            self.pinned_bytes = new_pinned;
            return Ok(token);
        }

        if self.slots.len() >= self.max_open_leases {
            return Err(LIMIT);
        }
        let slot_index = self.slots.len();
        let token = encode_token(slot_index, self.registry_id, tag).ok_or(LIMIT)?;
        self.slots.push(LeaseSlot {
            tag,
            entry: Some(entry),
        });
        self.next_tag = next_tag;
        self.open_leases += 1;
        self.pinned_bytes = new_pinned;
        Ok(token)
    }

    fn get_entry(&self, token: u64) -> Result<&Arc<Entry>, i32> {
        let (slot_index, tag) = decode_token(token, self.registry_id).ok_or(ABSENT)?;
        let slot = self.slots.get(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        slot.entry.as_ref().ok_or(ABSENT)
    }

    /// Acquire a generation-checked read lease from the process-wide `master_store`.
    pub fn acquire(&mut self, key: &[u8], expected_generation: u64) -> Result<u64, i32> {
        if self.closing {
            return Err(CLOSED);
        }
        let remaining = self.remaining_budget()?;
        let entry = master_store::with_store(|s| {
            s.acquire_read_lease_entry(key, expected_generation, remaining)
        })?;
        self.pin_entry(entry)
    }

    /// Read frozen metadata for an open lease token.
    pub fn info(&self, token: u64) -> Result<LeaseInfo, i32> {
        let entry = self.get_entry(token)?;
        Ok(entry_info(entry))
    }

    /// Perform a checked byte-range copy from an open lease token.
    pub fn read_range(
        &self,
        token: u64,
        part: u32,
        offset: u64,
        byte_len: u64,
    ) -> Result<Vec<u8>, i32> {
        let entry = self.get_entry(token)?;
        Ok(slice_entry_range(entry, part, offset, byte_len)?.to_vec())
    }

    /// Release an open lease token once. Releasing a dead/stale token fails with `ABSENT`.
    pub fn release(&mut self, token: u64) -> Result<(), i32> {
        let (slot_index, tag) = decode_token(token, self.registry_id).ok_or(ABSENT)?;
        let slot = self.slots.get_mut(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let entry = slot.entry.take().ok_or(ABSENT)?;
        slot.tag = 0;
        self.free_slots.push(slot_index);
        let charge = entry_pinned_bytes(&entry).unwrap_or(0);
        self.open_leases = self.open_leases.saturating_sub(1);
        self.pinned_bytes = self.pinned_bytes.saturating_sub(charge);
        if self.closing && self.open_leases == 0 {
            self.slots.clear();
            self.slots.shrink_to_fit();
            self.free_slots.clear();
            self.free_slots.shrink_to_fit();
        }
        drop(entry);
        Ok(())
    }

    /// Begin closing: rejects new acquisitions (`CLOSED`) and advances the
    /// lifecycle epoch. Returns `BUSY` while open leases remain without freeing
    /// them; drains slot storage and returns `OK` once zero leases are open.
    pub fn close(&mut self) -> i32 {
        self.closing = true;
        self.lifecycle_epoch = self.lifecycle_epoch.wrapping_add(1);
        if self.open_leases > 0 {
            return BUSY;
        }
        self.slots.clear();
        self.slots.shrink_to_fit();
        self.free_slots.clear();
        self.free_slots.shrink_to_fit();
        OK
    }

    /// Reopen a drained registry. Refuses `BUSY` while any lease remains open.
    pub fn reopen(&mut self) -> i32 {
        if self.open_leases > 0 {
            return BUSY;
        }
        self.closing = false;
        self.lifecycle_epoch = self.lifecycle_epoch.wrapping_add(1);
        OK
    }

    /// Current open-lease count, pinned bytes, limits, and closing flag.
    pub fn stats(&self) -> LeaseStats {
        LeaseStats {
            open_leases: self.open_leases as u64,
            pinned_bytes: self.pinned_bytes,
            max_open_leases: self.max_open_leases as u64,
            max_pinned_bytes: self.max_pinned_bytes,
            closing: self.closing,
        }
    }
}

static REGISTRY: OnceLock<Mutex<ReadLeaseRegistry>> = OnceLock::new();

fn registry() -> Result<std::sync::MutexGuard<'static, ReadLeaseRegistry>, i32> {
    REGISTRY
        .get_or_init(|| Mutex::new(ReadLeaseRegistry::default()))
        .lock()
        .map_err(|_| POISONED)
}

/// Process-wide safe Rust helper:
/// - Phase 1 (`REGISTRY` lock): check `!closing`, open-lease headroom, remaining
///   byte budget, and capture `lifecycle_epoch`.
/// - Phase 2 (`STORE` lock, `REGISTRY` unlocked): validate key, generation,
///   size vs remaining budget (before hashing), and SHA-256; clone `Arc<Entry>`.
/// - Phase 3 (`REGISTRY -> STORE` lock order): confirm `lifecycle_epoch` is
///   unchanged, `!closing`, live store key still names the exact `Arc<Entry>`,
///   and budgets hold, then publish the token atomically.
pub fn acquire(key: &[u8], expected_generation: u64) -> Result<u64, i32> {
    let (epoch, mut remaining) = {
        let guard = registry()?;
        if guard.closing {
            return Err(CLOSED);
        }
        (guard.lifecycle_epoch, guard.remaining_budget()?)
    };
    loop {
        let phase2 = master_store::with_store(|s| {
            s.acquire_read_lease_entry(key, expected_generation, remaining)
        });
        let mut guard = registry()?;
        if guard.closing || guard.lifecycle_epoch != epoch {
            drop(guard);
            drop(phase2);
            return Err(CLOSED);
        }
        let entry = match phase2 {
            Ok(entry) => entry,
            Err(LIMIT) => {
                let refreshed = guard.remaining_budget()?;
                if refreshed > remaining {
                    remaining = refreshed;
                    continue;
                }
                return Err(LIMIT);
            }
            Err(status) => return Err(status),
        };
        let charge = entry_pinned_bytes(&entry)?;
        if guard.open_leases >= guard.max_open_leases
            || guard
                .pinned_bytes
                .checked_add(charge)
                .is_none_or(|n| n > guard.max_pinned_bytes)
        {
            drop(guard);
            drop(entry);
            return Err(LIMIT);
        }
        // Final atomic admission under REGISTRY -> STORE so live-entry identity,
        // budget, and token publication happen together while the entry is live.
        enum FinalCheck {
            Published(u64),
            RetryRecipe(u64),
        }
        let outcome = master_store::with_store(|s| {
            let live = s.entry(key)?;
            if live.read_lease_generation() != expected_generation {
                return Err(GENERATION_MISMATCH);
            }
            if !Arc::ptr_eq(live, &entry) {
                return Ok(FinalCheck::RetryRecipe(guard.remaining_budget()?));
            }
            let token = guard.pin_entry(Arc::clone(&entry))?;
            Ok(FinalCheck::Published(token))
        })?;
        match outcome {
            FinalCheck::Published(token) => return Ok(token),
            FinalCheck::RetryRecipe(refreshed) => {
                drop(guard);
                drop(entry);
                remaining = refreshed;
            }
        }
    }
}

/// Process-wide safe Rust helper: read metadata outside both mutexes after
/// cloning `Arc<Entry>` under the lease-table mutex.
pub fn info(token: u64) -> Result<LeaseInfo, i32> {
    let entry = {
        let guard = registry()?;
        Arc::clone(guard.get_entry(token)?)
    };
    Ok(entry_info(&entry))
}

/// Process-wide safe Rust helper: perform checked byte-range read outside both
/// mutexes after cloning `Arc<Entry>` under the lease-table mutex.
pub fn read_range(token: u64, part: u32, offset: u64, byte_len: u64) -> Result<Vec<u8>, i32> {
    let entry = {
        let guard = registry()?;
        Arc::clone(guard.get_entry(token)?)
    };
    Ok(slice_entry_range(&entry, part, offset, byte_len)?.to_vec())
}

/// Process-wide safe Rust helper: release lease `token` and drop its `Arc<Entry>`
/// outside the lease-table mutex.
pub fn release(token: u64) -> Result<(), i32> {
    let dropped = {
        let mut guard = registry()?;
        let (slot_index, tag) = decode_token(token, guard.registry_id).ok_or(ABSENT)?;
        let slot = guard.slots.get_mut(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let entry = slot.entry.take().ok_or(ABSENT)?;
        slot.tag = 0;
        guard.free_slots.push(slot_index);
        let charge = entry_pinned_bytes(&entry).unwrap_or(0);
        guard.open_leases = guard.open_leases.saturating_sub(1);
        guard.pinned_bytes = guard.pinned_bytes.saturating_sub(charge);
        if guard.closing && guard.open_leases == 0 {
            guard.slots.clear();
            guard.slots.shrink_to_fit();
            guard.free_slots.clear();
            guard.free_slots.shrink_to_fit();
        }
        entry
    };
    drop(dropped);
    Ok(())
}

/// Process-wide safe Rust helper: initiate close/drain.
pub fn close() -> Result<(), i32> {
    let status = {
        let mut guard = registry()?;
        guard.close()
    };
    if status == OK { Ok(()) } else { Err(status) }
}

/// Process-wide safe Rust helper: reopen once drained (`open_leases == 0`).
pub fn reopen() -> Result<(), i32> {
    let status = {
        let mut guard = registry()?;
        guard.reopen()
    };
    if status == OK { Ok(()) } else { Err(status) }
}

/// Process-wide safe Rust helper: inspect lease counters and limits.
pub fn stats() -> Result<LeaseStats, i32> {
    let guard = registry()?;
    Ok(guard.stats())
}

fn header_span_is_valid<T>(pointer: *const T) -> bool {
    !pointer.is_null()
        && (pointer as usize).is_multiple_of(std::mem::align_of::<T>())
        && (pointer as usize).checked_add(8).is_some()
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

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_read_leases_abi() -> u32 {
    ABI_VERSION
}

/// Acquire a generation-checked exact-byte read lease on `(key, expected_generation)`.
/// On success writes a nonzero generation-tagged token to `*token`; on any refusal
/// `*token` is untouched and counters do not change.
///
/// # Safety
/// - Null `request`, null `token`, misaligned `request` or `token`, and
///   overlapping `token` / `request` / `key` spans are rejected with `INVALID`
///   without dereferencing or writing `*token`.
/// - When `request` is non-null, its first 8 bytes (`abi_version`, `record_size`)
///   must be initialized and readable for unaligned inspection; if those match
///   `ABI_VERSION` and `sizeof(MasterReadLeaseAcquireRequestV1)`, the entire
///   aligned request struct must be initialized and readable, and `key` (when
///   non-null and `key_len > 0` without address-space wrap) must address
///   `key_len` readable bytes for the duration of the call.
/// - When `token` is non-null and aligned, it must address one writable `u64`.
/// - No caller pointer is retained after return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_read_leases_acquire_v1(
    request: *const MasterReadLeaseAcquireRequestV1,
    token: *mut u64,
) -> i32 {
    if !header_span_is_valid(request) || !span_is_valid(token.cast_const(), 1) {
        return INVALID;
    }
    // SAFETY: non-null, aligned; caller guarantees the 8-byte ABI header is
    // initialized and readable without wrap so `read_unaligned` inspects it.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION
        || record_size != ACQUIRE_REQUEST_SIZE
        || !span_is_valid(request, 1)
    {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and `record_size` matches full struct layout.
    let req = unsafe { std::ptr::read(request) };
    let Ok(key_len) = usize::try_from(req.key_len) else {
        return INVALID;
    };
    if !span_is_valid(req.key, key_len) {
        return INVALID;
    }
    let token_addr = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(
        token_addr,
        token_len,
        request as usize,
        ACQUIRE_REQUEST_SIZE as usize,
    ) || ranges_overlap(token_addr, token_len, req.key as usize, key_len)
    {
        return INVALID;
    }
    // SAFETY: `span_is_valid` verified non-null/bounds when `key_len > 0`.
    let key_slice: &[u8] = if key_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(req.key, key_len) }
    };
    match catch_unwind(AssertUnwindSafe(|| {
        acquire(key_slice, req.expected_generation)
    })) {
        Ok(Ok(value)) => {
            // SAFETY: caller provided one aligned, exclusive writable u64.
            unsafe { *token = value };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Inspect frozen metadata (`generation`, lengths, `sha256`, `has_recipe`) of
/// open lease `token`. Caller initializes `info.abi_version = 1` and
/// `info.record_size = sizeof(MasterReadLeaseInfoV1)`; on any failure `*info` is
/// left untouched.
///
/// # Safety
/// - Null or misaligned `info_out` is rejected with `INVALID` before reading
///   or writing.
/// - When `info_out` is non-null and aligned, its 8-byte `{abi_version,
///   record_size}` header must be initialized and readable, and if accepted it
///   must address one writable `MasterReadLeaseInfoV1`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_read_leases_info_v1(
    token: u64,
    info_out: *mut MasterReadLeaseInfoV1,
) -> i32 {
    if !header_span_is_valid(info_out.cast_const()) {
        return INVALID;
    }
    // SAFETY: non-null, aligned; caller guarantees the 8-byte ABI header is
    // initialized and readable without wrap before writing.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(info_out.cast::<u32>()),
            std::ptr::read_unaligned(info_out.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION
        || record_size != INFO_SIZE
        || !span_is_valid(info_out.cast_const(), 1)
    {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| info(token))) {
        Ok(Ok(meta)) => {
            let filled = MasterReadLeaseInfoV1 {
                abi_version: ABI_VERSION,
                record_size: INFO_SIZE,
                generation: meta.generation,
                data_len: meta.data_len,
                wrapper_len: meta.wrapper_len,
                recipe_len: meta.recipe_len,
                sha256: meta.sha256,
                has_recipe: u32::from(meta.has_recipe),
                reserved: 0,
            };
            // SAFETY: caller provided one aligned, exclusive writable struct.
            unsafe { std::ptr::write(info_out, filled) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Checked byte-range read from an open lease outside both mutexes.
/// Returns the required byte length (`>= 0`) and copies ONLY when it fits in
/// `capacity`; insufficient capacity (including null/0 length queries) leaves
/// `output` byte-for-byte untouched. Failures return a negated status (`< 0`).
///
/// # Safety
/// - Null or misaligned `request`, null `output` with nonzero `capacity`,
///   wrapping/oversized `output` descriptors (`capacity > isize::MAX`), and
///   overlapping `request` / `output` spans are rejected with `-(INVALID)`
///   without dereferencing `output` or mutating state.
/// - When `request` is non-null and aligned, its first 8 bytes (`abi_version`,
///   `record_size`) must be initialized and readable; if accepted, the full
///   `MasterReadLeaseRangeRequestV1` must be initialized and readable.
/// - When `capacity > 0` and non-overlapping, `output` must address `capacity`
///   writable bytes for this call. `output == NULL && capacity == 0` is valid
///   for length queries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_read_leases_read_range_v1(
    request: *const MasterReadLeaseRangeRequestV1,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if !header_span_is_valid(request) || !span_is_valid(output.cast_const(), capacity) {
        return -(INVALID as i64);
    }
    // SAFETY: non-null, aligned; caller guarantees the 8-byte ABI header is
    // initialized and readable without wrap before copying the struct.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != RANGE_REQUEST_SIZE || !span_is_valid(request, 1)
    {
        return -(INVALID as i64);
    }
    if ranges_overlap(
        output as usize,
        capacity,
        request as usize,
        RANGE_REQUEST_SIZE as usize,
    ) {
        return -(INVALID as i64);
    }
    // SAFETY: non-null, aligned, and `record_size` matches full struct layout.
    let req = unsafe { std::ptr::read(request) };
    if req.reserved != 0 || req.part > PART_RECIPE {
        return -(INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<i64, i32> {
        // Pin Arc<Entry> briefly under the lease mutex, then slice & copy outside both mutexes.
        let entry = {
            let guard = registry()?;
            Arc::clone(guard.get_entry(req.token)?)
        };
        let slice = slice_entry_range(&entry, req.part, req.offset, req.byte_len)?;
        let required = i64::try_from(slice.len()).map_err(|_| LIMIT)?;
        if slice.len() <= capacity && !slice.is_empty() {
            // SAFETY: capacity and non-aliasing checked above; caller owns output exclusively.
            unsafe {
                std::ptr::copy_nonoverlapping(slice.as_ptr(), output, slice.len());
            }
        }
        Ok(required)
    }));
    match result {
        Ok(Ok(required)) => required,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Release open lease `token` once. Unknown, `0`, or already-released tokens
/// return `ABSENT` (1).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_read_leases_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Begin closing the lease facility (rejecting new acquisitions with `CLOSED`).
/// Returns `BUSY` (15) while leases remain open without freeing them; returns
/// `OK` (0) once drained.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_read_leases_close_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(close)) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Reopen the lease facility after a drain. Returns `BUSY` (15) while any lease
/// remains open.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_master_read_leases_reopen_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(reopen)) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Snapshot current open-lease count, pinned bytes, limits, and closing state.
/// Caller initializes `stats.abi_version = 1` and
/// `stats.record_size = sizeof(MasterReadLeaseStatsV1)`.
///
/// # Safety
/// - Null or misaligned `stats_out` is rejected with `INVALID`.
/// - When `stats_out` is non-null and aligned, its 8-byte `{abi_version,
///   record_size}` header must be initialized and readable, and if accepted it
///   must address one writable `MasterReadLeaseStatsV1`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_master_read_leases_stats_v1(
    stats_out: *mut MasterReadLeaseStatsV1,
) -> i32 {
    if !header_span_is_valid(stats_out.cast_const()) {
        return INVALID;
    }
    // SAFETY: non-null, aligned; caller guarantees the 8-byte ABI header is
    // initialized and readable without wrap before writing.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(stats_out.cast::<u32>()),
            std::ptr::read_unaligned(stats_out.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION
        || record_size != STATS_SIZE
        || !span_is_valid(stats_out.cast_const(), 1)
    {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(stats)) {
        Ok(Ok(snapshot)) => {
            let filled = MasterReadLeaseStatsV1 {
                abi_version: ABI_VERSION,
                record_size: STATS_SIZE,
                open_leases: snapshot.open_leases,
                pinned_bytes: snapshot.pinned_bytes,
                max_open_leases: snapshot.max_open_leases,
                max_pinned_bytes: snapshot.max_pinned_bytes,
                closing: u32::from(snapshot.closing),
                reserved: 0,
            };
            // SAFETY: caller provided one aligned, exclusive writable struct.
            unsafe { std::ptr::write(stats_out, filled) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_record_layouts_match_header_sizes() {
        assert_eq!(std::mem::size_of::<MasterReadLeaseAcquireRequestV1>(), 32);
        assert_eq!(std::mem::size_of::<MasterReadLeaseInfoV1>(), 80);
        assert_eq!(std::mem::size_of::<MasterReadLeaseRangeRequestV1>(), 40);
        assert_eq!(std::mem::size_of::<MasterReadLeaseStatsV1>(), 48);
    }

    #[test]
    fn bounded_registry_enforces_open_lease_and_pinned_byte_budgets_and_isolation() {
        let mut store = master_store::Store::default();
        let (gen1, _) = store
            .put(b"m-u1", &[10, 20, 30, 40], b"TopoDS_Shape")
            .unwrap();
        let (gen2, _) = store.put(b"m-u2", &[1, 2, 3], b"TopoDS_Shape").unwrap();
        let (gen3, _) = store.put(b"m-u3", &[9, 8], b"TopoDS_Shape").unwrap();
        let (gen4, _) = store.put(b"m-u4", &[1, 2], b"TopoDS_Shape").unwrap();
        store
            .set_recipe(b"m-u4", gen4, br#"{"recipe":"12345"}"#)
            .unwrap();

        let e4 = store
            .acquire_read_lease_entry(b"m-u1", gen1, u64::MAX)
            .unwrap();
        let e3 = store
            .acquire_read_lease_entry(b"m-u2", gen2, u64::MAX)
            .unwrap();
        let e2 = store
            .acquire_read_lease_entry(b"m-u3", gen3, u64::MAX)
            .unwrap();
        let e_recipe = store
            .acquire_read_lease_entry(b"m-u4", gen4, u64::MAX)
            .unwrap();

        let mut reg = ReadLeaseRegistry::with_limits(2, 6).expect("valid limits");
        let mut other = ReadLeaseRegistry::with_limits(2, 6).expect("other registry");
        let t1 = reg.pin_entry(Arc::clone(&e4)).expect("4 bytes <= 6");
        let other_tok = other.pin_entry(Arc::clone(&e2)).expect("2 bytes <= 6");
        // Tokens are strictly scoped to their issuing registry.
        assert_eq!(other.read_range(t1, PART_DATA, 0, 1), Err(ABSENT));
        assert_eq!(other.release(t1), Err(ABSENT));
        assert_eq!(reg.read_range(other_tok, PART_DATA, 0, 1), Err(ABSENT));
        other.release(other_tok).unwrap();

        assert_eq!(reg.stats().open_leases, 1);
        assert_eq!(reg.stats().pinned_bytes, 4);

        // Recipe bytes also count toward pinned_bytes budget: 2 data + 18 recipe = 20 > 6.
        assert_eq!(reg.pin_entry(Arc::clone(&e_recipe)), Err(LIMIT));

        // 4 + 3 = 7 > 6: pinned-byte budget refuses before token publication.
        assert_eq!(reg.pin_entry(Arc::clone(&e3)), Err(LIMIT));
        assert_eq!(reg.stats().open_leases, 1);
        assert_eq!(reg.stats().pinned_bytes, 4);

        // 4 + 2 = 6 <= 6: succeeds and reaches open-lease limit 2.
        let t2 = reg.pin_entry(Arc::clone(&e2)).expect("4 + 2 == 6");
        assert_eq!(reg.stats().open_leases, 2);
        assert_eq!(reg.stats().pinned_bytes, 6);

        // Open-lease limit refuses even 2 bytes.
        assert_eq!(reg.pin_entry(Arc::clone(&e2)), Err(LIMIT));

        // Closing rejects new pins and returns BUSY while open leases remain.
        assert_eq!(reg.close(), BUSY);
        assert!(reg.stats().closing);
        assert_eq!(reg.reopen(), BUSY);
        assert_eq!(reg.pin_entry(Arc::clone(&e2)), Err(CLOSED));

        // Existing open leases stay readable during drain.
        assert_eq!(reg.read_range(t1, PART_DATA, 1, 2).unwrap(), vec![20, 30]);
        assert_eq!(reg.read_range(t2, PART_DATA, 0, 2).unwrap(), vec![9, 8]);

        reg.release(t1).unwrap();
        assert_eq!(reg.release(t1), Err(ABSENT));
        assert_eq!(reg.close(), BUSY);
        reg.release(t2).unwrap();
        assert_eq!(reg.close(), OK);
        assert_eq!(reg.stats().open_leases, 0);
        assert_eq!(reg.stats().pinned_bytes, 0);

        // Reopen succeeds once drained and previously released tokens never alias.
        assert_eq!(reg.reopen(), OK);
        let t3 = reg.pin_entry(e4).expect("reopened");
        assert_ne!(t3, t1);
        assert_eq!(reg.read_range(t1, PART_DATA, 0, 1), Err(ABSENT));
        assert_eq!(
            reg.read_range(t3, PART_DATA, 0, 4).unwrap(),
            vec![10, 20, 30, 40]
        );
        reg.release(t3).unwrap();
    }
}
