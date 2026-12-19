// SPDX-License-Identifier: GPL-3.0-or-later
//! Private binding-candidate preparation, sealing, and rollback (A1 S3 future
//! slice 3b, OURS policy).
//!
//! Transactions validate explicitly supplied `(UUID16, master_key, generation)`
//! records against `master_store::Store` via the read-only accessor
//! `Store::prepare_private_binding_candidate` and pin immutable `Arc<Entry>`
//! handles inside task-owned transaction storage.
//!
//! Isolation guarantees:
//! - `prepare`, `inspect`, `commit` (seal), `abort`, and `release` operate ONLY
//!   on the task-owned private candidate.
//! - `commit` transitions a `Prepared` candidate to `Sealed` for inspection or
//!   downstream ownership transfer; it NEVER swaps, clears, restores, or
//!   otherwise publishes to `Store.objects`, and creates no Undo record.
//! - `abort` discards a `Prepared` candidate and drops its transaction pins.
//! - `release` closes either `Prepared` or `Sealed` ownership and drains pins.
//! - Generation-tagged tokens prevent stale-handle reuse across release/abort,
//!   slot reuse, and close/reopen, but are NOT an active binding epoch or proof
//!   of concurrency protection for existing `Store` mutators.
//! - `close` advances the lifecycle epoch, rejects new preparations and
//!   inspection-lease acquisitions (`CLOSED`), cancels pending `Prepared`
//!   transactions, and returns `BUSY` (without freeing retained ownership)
//!   while any `Sealed` transaction, open inspection lease, or in-flight pin
//!   reference remains; once drained, slot storage drains cleanly (`OK`).

use crate::master_store::{self, ABSENT, INVALID, LIMIT, OK, PANIC, POISONED, PinnedBinding};
use std::{
    collections::HashSet,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub const ABI_VERSION: u32 = 1;
pub const HEADER_SIZE: usize = 48;
pub const RECORD_PREFIX_SIZE: usize = 104;
pub const KIND_CANDIDATE_BINDING: u32 = 1;
pub const FLAG_HAS_RECIPE: u32 = 1;

pub const STATE_PREPARED: u32 = 1;
pub const STATE_SEALED: u32 = 2;

/// `close` or `reopen` refused while sealed transactions, inspection leases,
/// or in-flight pin references remain open (retain and retry; never frees).
pub const BUSY: i32 = 15;
/// Acquisition refused because the facility is closing/closed or spanned a
/// close/reopen lifecycle transition.
pub const CLOSED: i32 = 16;
/// `commit` or `abort` refused because the candidate is already sealed.
pub const ALREADY_SEALED: i32 = 17;

// OURS: bounded process-wide admission defaults for private candidate staging.
pub const DEFAULT_MAX_TRANSACTIONS: usize = 4096;
pub const DEFAULT_MAX_INSPECTION_LEASES: usize = 4096;
pub const DEFAULT_MAX_CANDIDATE_RECORDS: u64 = 1_000_000;
pub const DEFAULT_MAX_LIVE_RECORDS: u64 = 1_000_000;
pub const DEFAULT_MAX_PINNED_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_INSPECT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_KEY_BYTES: u64 = 256;

const SLOT_BITS: u32 = 16;
const KIND_BITS: u32 = 1;
const REGISTRY_BITS: u32 = 19;
const TAG_SHIFT: u32 = SLOT_BITS + KIND_BITS + REGISTRY_BITS;
const MAX_SLOT_CAPACITY: usize = 1 << SLOT_BITS;
const SLOT_MASK: u64 = (1u64 << SLOT_BITS) - 1;
const KIND_TX: u64 = 0;
const KIND_LEASE: u64 = 1;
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

/// C ABI v1 candidate record descriptor. Begins with `abi_version`/`record_size`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BindingSwitchCandidateRecordV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub object: [u8; 16],
    pub generation: u64,
    pub key: *const u8,
    pub key_len: u64,
}

// SAFETY: plain C ABI descriptor; `key` is borrowed only for the synchronous
// duration of `prepare_v1` under explicit length bounds.
unsafe impl Send for BindingSwitchCandidateRecordV1 {}
unsafe impl Sync for BindingSwitchCandidateRecordV1 {}

const CANDIDATE_RECORD_SIZE: u32 = std::mem::size_of::<BindingSwitchCandidateRecordV1>() as u32;

/// C ABI v1 preparation request. Begins with `abi_version`/`record_size`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BindingSwitchPrepareRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub count: u64,
    pub records: *const BindingSwitchCandidateRecordV1,
    pub records_byte_len: u64,
}

// SAFETY: plain C ABI descriptor; `records` is borrowed only for the synchronous
// duration of `prepare_v1` under explicit count and byte-length bounds.
unsafe impl Send for BindingSwitchPrepareRequestV1 {}
unsafe impl Sync for BindingSwitchPrepareRequestV1 {}

const PREPARE_REQUEST_SIZE: u32 = std::mem::size_of::<BindingSwitchPrepareRequestV1>() as u32;

/// C ABI v1 sealing receipt written by `commit_v1`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindingSwitchCommitReceiptV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub record_count: u64,
    pub pinned_bytes: u64,
}

const COMMIT_RECEIPT_SIZE: u32 = std::mem::size_of::<BindingSwitchCommitReceiptV1>() as u32;

/// C ABI v1 registry accounting snapshot written by `stats_v1`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindingSwitchPrepareStatsV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub open_transactions: u64,
    pub prepared_transactions: u64,
    pub sealed_transactions: u64,
    pub open_inspection_leases: u64,
    pub live_pinned_records: u64,
    pub live_pinned_bytes: u64,
    pub max_transactions: u64,
    pub max_inspection_leases: u64,
    pub max_pinned_bytes: u64,
    pub closing: u32,
    pub reserved: u32,
}

const STATS_SIZE: u32 = std::mem::size_of::<BindingSwitchPrepareStatsV1>() as u32;

/// Safe Rust input record for private binding-candidate preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateRecordInput<'a> {
    pub object: master_store::ObjectId,
    pub key: &'a [u8],
    pub generation: u64,
}

/// Lifecycle state of a private candidate transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateState {
    Prepared,
    Sealed,
}

impl CandidateState {
    fn as_u32(self) -> u32 {
        match self {
            Self::Prepared => STATE_PREPARED,
            Self::Sealed => STATE_SEALED,
        }
    }
}

/// Safe Rust receipt produced by sealing a private candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitReceipt {
    pub token: u64,
    pub record_count: u64,
    pub pinned_bytes: u64,
}

/// Safe Rust accounting snapshot for `CandidateRegistry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryStats {
    pub open_transactions: u64,
    pub prepared_transactions: u64,
    pub sealed_transactions: u64,
    pub open_inspection_leases: u64,
    pub live_pinned_records: u64,
    pub live_pinned_bytes: u64,
    pub max_transactions: u64,
    pub max_inspection_leases: u64,
    pub max_pinned_bytes: u64,
    pub closing: bool,
}

/// Safe Rust decoded view of a single pinned candidate record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedCandidateRecord {
    pub uuid: master_store::ObjectId,
    pub generation: u64,
    pub key: Vec<u8>,
    pub data: Vec<u8>,
    pub recipe: Option<Vec<u8>>,
    pub wrapper: Vec<u8>,
    pub sha256: [u8; 32],
}

/// Safe Rust decoded view of a prepared or sealed private candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedCandidate {
    pub token: u64,
    pub state: CandidateState,
    pub pinned_bytes: u64,
    pub records: Vec<DecodedCandidateRecord>,
}

#[derive(Default, Clone, Copy)]
struct MetricsState {
    active_payloads: usize,
    pinned_records: u64,
    pinned_bytes: u64,
}

struct CandidatePayload {
    pins: Vec<PinnedBinding>,
    pinned_bytes: u64,
    serialized_len: usize,
    metrics: Arc<Mutex<MetricsState>>,
}

impl Drop for CandidatePayload {
    fn drop(&mut self) {
        let record_count = self.pins.len() as u64;
        // Drop pinned Arc<Entry> values BEFORE decrementing the accounting
        // snapshot so `is_drained()` never observes 0 while pins still live.
        let dropped_pins = std::mem::take(&mut self.pins);
        drop(dropped_pins);
        if let Ok(mut state) = self.metrics.lock() {
            state.active_payloads = state.active_payloads.saturating_sub(1);
            state.pinned_records = state.pinned_records.saturating_sub(record_count);
            state.pinned_bytes = state.pinned_bytes.saturating_sub(self.pinned_bytes);
        }
    }
}

struct TransactionEntry {
    state: CandidateState,
    payload: Arc<CandidatePayload>,
}

struct TransactionSlot {
    tag: u64,
    entry: Option<TransactionEntry>,
}

struct InspectionLeaseEntry {
    tx_token: u64,
    state: CandidateState,
    payload: Arc<CandidatePayload>,
}

struct InspectionLeaseSlot {
    tag: u64,
    entry: Option<InspectionLeaseEntry>,
}

#[derive(Clone, Copy)]
struct PrepareAdmission {
    epoch: u64,
    remaining_bytes: u64,
}

/// Bounded generation-tagged private candidate transaction registry.
pub struct CandidateRegistry {
    registry_id: u64,
    max_transactions: usize,
    max_inspection_leases: usize,
    max_live_records: u64,
    max_pinned_bytes: u64,
    open_transactions: usize,
    prepared_transactions: usize,
    sealed_transactions: usize,
    open_inspection_leases: usize,
    in_flight_inspections: usize,
    in_flight_prepares: usize,
    active_closes: usize,
    next_tag: u64,
    lifecycle_epoch: u64,
    closing: bool,
    metrics: Arc<Mutex<MetricsState>>,
    tx_slots: Vec<TransactionSlot>,
    free_tx_slots: Vec<usize>,
    lease_slots: Vec<InspectionLeaseSlot>,
    free_lease_slots: Vec<usize>,
}

impl Default for CandidateRegistry {
    fn default() -> Self {
        let registry_id = allocate_registry_id().unwrap_or(0);
        Self {
            registry_id,
            max_transactions: DEFAULT_MAX_TRANSACTIONS,
            max_inspection_leases: DEFAULT_MAX_INSPECTION_LEASES,
            max_live_records: DEFAULT_MAX_LIVE_RECORDS,
            max_pinned_bytes: DEFAULT_MAX_PINNED_BYTES,
            open_transactions: 0,
            prepared_transactions: 0,
            sealed_transactions: 0,
            open_inspection_leases: 0,
            in_flight_inspections: 0,
            in_flight_prepares: 0,
            active_closes: 0,
            next_tag: 1,
            lifecycle_epoch: 1,
            closing: false,
            metrics: Arc::new(Mutex::new(MetricsState::default())),
            tx_slots: Vec::new(),
            free_tx_slots: Vec::new(),
            lease_slots: Vec::new(),
            free_lease_slots: Vec::new(),
        }
    }
}

fn encode_token(slot: usize, kind: u64, registry_id: u64, tag: u64) -> Option<u64> {
    if slot >= MAX_SLOT_CAPACITY
        || (kind != KIND_TX && kind != KIND_LEASE)
        || registry_id == 0
        || registry_id > REGISTRY_MASK
        || tag == 0
        || tag > MAX_TAG
    {
        return None;
    }
    Some(
        (tag << TAG_SHIFT)
            | (registry_id << (SLOT_BITS + KIND_BITS))
            | (kind << SLOT_BITS)
            | (slot as u64),
    )
}

fn decode_token(token: u64, expected_kind: u64, expected_registry_id: u64) -> Option<(usize, u64)> {
    if token == 0 || expected_registry_id == 0 {
        return None;
    }
    let tag = token >> TAG_SHIFT;
    let registry_id = (token >> (SLOT_BITS + KIND_BITS)) & REGISTRY_MASK;
    let kind = (token >> SLOT_BITS) & 1;
    let slot = (token & SLOT_MASK) as usize;
    if tag == 0 || kind != expected_kind || registry_id != expected_registry_id {
        return None;
    }
    Some((slot, tag))
}

fn pins_byte_charge(pins: &[PinnedBinding]) -> Result<u64, i32> {
    let mut total: u64 = 0;
    for pin in pins {
        let recipe_len = pin.recipe.as_ref().map_or(0u64, |r| r.len() as u64);
        let item = (pin.data.len() as u64)
            .checked_add(recipe_len)
            .ok_or(LIMIT)?;
        total = total.checked_add(item).ok_or(LIMIT)?;
    }
    Ok(total)
}

fn checked_serialized_len(pins: &[PinnedBinding]) -> Result<usize, i32> {
    let mut total: u64 = HEADER_SIZE as u64;
    for pin in pins {
        let recipe_len = pin.recipe.as_ref().map_or(0u64, |r| r.len() as u64);
        let payload_len = (pin.key.len() as u64)
            .checked_add(pin.data.len() as u64)
            .and_then(|n| n.checked_add(recipe_len))
            .and_then(|n| n.checked_add(pin.wrapper.len() as u64))
            .ok_or(LIMIT)?;
        let record_len = (RECORD_PREFIX_SIZE as u64)
            .checked_add(payload_len)
            .ok_or(LIMIT)?;
        if record_len > u32::MAX as u64 {
            return Err(LIMIT);
        }
        total = total.checked_add(record_len).ok_or(LIMIT)?;
    }
    if total > MAX_INSPECT_BYTES {
        return Err(LIMIT);
    }
    usize::try_from(total).map_err(|_| LIMIT)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn serialize_candidate(token: u64, state: CandidateState, payload: &CandidatePayload) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.serialized_len);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, HEADER_SIZE as u32);
    put_u64(&mut out, token);
    put_u32(&mut out, state.as_u32());
    put_u32(&mut out, 0);
    put_u64(&mut out, payload.pins.len() as u64);
    put_u64(&mut out, payload.pinned_bytes);
    put_u64(&mut out, 0);

    for pin in &payload.pins {
        let recipe_len = pin.recipe.as_ref().map_or(0, |r| r.len());
        let record_size =
            RECORD_PREFIX_SIZE + pin.key.len() + pin.data.len() + recipe_len + pin.wrapper.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, KIND_CANDIDATE_BINDING);
        put_u32(&mut out, u32::from(pin.recipe.is_some()) * FLAG_HAS_RECIPE);
        out.extend_from_slice(&pin.object);
        put_u64(&mut out, pin.generation);
        put_u64(&mut out, pin.key.len() as u64);
        put_u64(&mut out, pin.data.len() as u64);
        put_u64(&mut out, recipe_len as u64);
        put_u64(&mut out, pin.wrapper.len() as u64);
        out.extend_from_slice(&pin.sha256);
        out.extend_from_slice(pin.key.as_bytes());
        out.extend_from_slice(&pin.data);
        if let Some(recipe) = &pin.recipe {
            out.extend_from_slice(recipe.as_bytes());
        }
        out.extend_from_slice(pin.wrapper.as_bytes());
    }
    out
}

impl CandidateRegistry {
    /// Construct an isolated registry with explicit admission bounds (for tests).
    pub fn with_limits(
        max_transactions: usize,
        max_inspection_leases: usize,
        max_pinned_bytes: u64,
    ) -> Result<Self, i32> {
        Self::with_full_limits(
            max_transactions,
            max_inspection_leases,
            DEFAULT_MAX_LIVE_RECORDS,
            max_pinned_bytes,
        )
    }

    /// Construct an isolated registry with explicit transaction, lease, live-record,
    /// and pinned-byte bounds (for tests).
    pub fn with_full_limits(
        max_transactions: usize,
        max_inspection_leases: usize,
        max_live_records: u64,
        max_pinned_bytes: u64,
    ) -> Result<Self, i32> {
        if max_transactions == 0
            || max_transactions > MAX_SLOT_CAPACITY
            || max_inspection_leases == 0
            || max_inspection_leases > MAX_SLOT_CAPACITY
        {
            return Err(INVALID);
        }
        Ok(Self {
            max_transactions,
            max_inspection_leases,
            max_live_records,
            max_pinned_bytes,
            ..Self::default()
        })
    }

    fn metrics_snapshot(&self) -> Result<MetricsState, i32> {
        self.metrics
            .lock()
            .map(|guard| *guard)
            .map_err(|_| POISONED)
    }

    fn is_drained(&self) -> Result<bool, i32> {
        let metrics = self.metrics_snapshot()?;
        Ok(self.open_transactions == 0
            && self.open_inspection_leases == 0
            && self.in_flight_inspections == 0
            && self.in_flight_prepares == 0
            && metrics.active_payloads == 0)
    }

    fn drain_if_closing_and_idle(&mut self) -> Result<bool, i32> {
        if self.closing && self.is_drained()? {
            self.tx_slots.clear();
            self.tx_slots.shrink_to_fit();
            self.free_tx_slots.clear();
            self.free_tx_slots.shrink_to_fit();
            self.lease_slots.clear();
            self.lease_slots.shrink_to_fit();
            self.free_lease_slots.clear();
            self.free_lease_slots.shrink_to_fit();
            return Ok(true);
        }
        Ok(false)
    }

    fn next_tag(&mut self) -> Result<u64, i32> {
        let tag = self.next_tag;
        if tag == 0 || tag > MAX_TAG {
            return Err(LIMIT);
        }
        self.next_tag = tag.checked_add(1).ok_or(LIMIT)?;
        Ok(tag)
    }

    fn lifecycle_epoch(&self) -> u64 {
        self.lifecycle_epoch
    }

    /// Pre-check admission before reading `Store` and register an in-flight
    /// prepare reference; returns the lifecycle epoch and remaining byte budget.
    /// If `expected_epoch` is supplied, checks epoch change before `LIMIT`.
    fn prepare_begin(
        &mut self,
        expected_epoch: Option<u64>,
        record_count: usize,
    ) -> Result<PrepareAdmission, i32> {
        if self.registry_id == 0 {
            return Err(LIMIT);
        }
        if self.closing {
            return Err(CLOSED);
        }
        if let Some(epoch) = expected_epoch
            && self.lifecycle_epoch != epoch
        {
            return Err(CLOSED);
        }
        if self.open_transactions >= self.max_transactions {
            return Err(LIMIT);
        }
        let metrics = self.metrics_snapshot()?;
        let next_records = metrics
            .pinned_records
            .checked_add(record_count as u64)
            .ok_or(LIMIT)?;
        if next_records > self.max_live_records {
            return Err(LIMIT);
        }
        let remaining_bytes = self.max_pinned_bytes.saturating_sub(metrics.pinned_bytes);
        self.in_flight_prepares += 1;
        Ok(PrepareAdmission {
            epoch: expected_epoch.unwrap_or(self.lifecycle_epoch),
            remaining_bytes,
        })
    }

    fn refresh_prepare_budget(&self, expected_epoch: u64) -> Result<Option<u64>, i32> {
        if self.closing || self.lifecycle_epoch != expected_epoch {
            return Err(CLOSED);
        }
        let metrics = self.metrics_snapshot()?;
        Ok(Some(
            self.max_pinned_bytes.saturating_sub(metrics.pinned_bytes),
        ))
    }

    fn finish_in_flight_prepare(&mut self) {
        self.in_flight_prepares = self.in_flight_prepares.saturating_sub(1);
        let _ = self.drain_if_closing_and_idle();
    }

    /// Finalize preparation under the registry lock after `Store` returned a
    /// validation result. Checks the lifecycle epoch BEFORE propagating any
    /// `Store` error so an in-flight prepare crossing close/reopen always
    /// reports `CLOSED`.
    fn prepare_finish(
        &mut self,
        expected_epoch: u64,
        store_result: Result<Vec<PinnedBinding>, i32>,
    ) -> Result<u64, i32> {
        if self.registry_id == 0 {
            return Err(LIMIT);
        }
        if self.closing || self.lifecycle_epoch != expected_epoch {
            return Err(CLOSED);
        }
        let pins = store_result?;
        if self.open_transactions >= self.max_transactions {
            return Err(LIMIT);
        }
        let pinned_bytes = pins_byte_charge(&pins)?;
        let serialized_len = checked_serialized_len(&pins)?;
        let metrics_arc = Arc::clone(&self.metrics);
        {
            let mut state = metrics_arc.lock().map_err(|_| POISONED)?;
            let next_records = state
                .pinned_records
                .checked_add(pins.len() as u64)
                .ok_or(LIMIT)?;
            if next_records > self.max_live_records {
                return Err(LIMIT);
            }
            let next_bytes = state.pinned_bytes.checked_add(pinned_bytes).ok_or(LIMIT)?;
            if next_bytes > self.max_pinned_bytes {
                return Err(LIMIT);
            }
            let tag = self.next_tag()?;
            let (slot_index, reused) = match self.free_tx_slots.pop() {
                Some(index) => (index, true),
                None => {
                    if self.tx_slots.len() >= self.max_transactions {
                        return Err(LIMIT);
                    }
                    (self.tx_slots.len(), false)
                }
            };
            let Some(token) = encode_token(slot_index, KIND_TX, self.registry_id, tag) else {
                if reused {
                    self.free_tx_slots.push(slot_index);
                }
                return Err(LIMIT);
            };
            state.active_payloads += 1;
            state.pinned_records = next_records;
            state.pinned_bytes = next_bytes;
            let payload = Arc::new(CandidatePayload {
                pins,
                pinned_bytes,
                serialized_len,
                metrics: Arc::clone(&self.metrics),
            });
            let entry = TransactionEntry {
                state: CandidateState::Prepared,
                payload,
            };
            if reused {
                if let Some(slot) = self.tx_slots.get_mut(slot_index) {
                    slot.tag = tag;
                    slot.entry = Some(entry);
                } else {
                    return Err(LIMIT);
                }
            } else {
                self.tx_slots.push(TransactionSlot {
                    tag,
                    entry: Some(entry),
                });
            }
            self.open_transactions += 1;
            self.prepared_transactions += 1;
            Ok(token)
        }
    }

    fn inspect_handle(&self, token: u64) -> Result<(CandidateState, Arc<CandidatePayload>), i32> {
        let (slot_index, tag) = decode_token(token, KIND_TX, self.registry_id).ok_or(ABSENT)?;
        let slot = self.tx_slots.get(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let entry = slot.entry.as_ref().ok_or(ABSENT)?;
        Ok((entry.state, Arc::clone(&entry.payload)))
    }

    fn begin_inspect(
        &mut self,
        token: u64,
    ) -> Result<(CandidateState, Arc<CandidatePayload>), i32> {
        let (state, payload) = self.inspect_handle(token)?;
        self.in_flight_inspections += 1;
        Ok((state, payload))
    }

    fn commit(&mut self, token: u64) -> Result<CommitReceipt, i32> {
        let (slot_index, tag) = decode_token(token, KIND_TX, self.registry_id).ok_or(ABSENT)?;
        let slot = self.tx_slots.get_mut(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let entry = slot.entry.as_mut().ok_or(ABSENT)?;
        if entry.state == CandidateState::Sealed {
            return Err(ALREADY_SEALED);
        }
        entry.state = CandidateState::Sealed;
        self.prepared_transactions = self.prepared_transactions.saturating_sub(1);
        self.sealed_transactions += 1;
        Ok(CommitReceipt {
            token,
            record_count: entry.payload.pins.len() as u64,
            pinned_bytes: entry.payload.pinned_bytes,
        })
    }

    fn abort(&mut self, token: u64) -> Result<Arc<CandidatePayload>, i32> {
        let (slot_index, tag) = decode_token(token, KIND_TX, self.registry_id).ok_or(ABSENT)?;
        let slot = self.tx_slots.get_mut(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let is_sealed = slot
            .entry
            .as_ref()
            .is_some_and(|e| e.state == CandidateState::Sealed);
        if is_sealed {
            return Err(ALREADY_SEALED);
        }
        let entry = slot.entry.take().ok_or(ABSENT)?;
        slot.tag = 0;
        self.free_tx_slots.push(slot_index);
        self.open_transactions = self.open_transactions.saturating_sub(1);
        self.prepared_transactions = self.prepared_transactions.saturating_sub(1);
        Ok(entry.payload)
    }

    fn release(&mut self, token: u64) -> Result<Arc<CandidatePayload>, i32> {
        let (slot_index, tag) = decode_token(token, KIND_TX, self.registry_id).ok_or(ABSENT)?;
        let slot = self.tx_slots.get_mut(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let entry = slot.entry.take().ok_or(ABSENT)?;
        slot.tag = 0;
        self.free_tx_slots.push(slot_index);
        self.open_transactions = self.open_transactions.saturating_sub(1);
        match entry.state {
            CandidateState::Prepared => {
                self.prepared_transactions = self.prepared_transactions.saturating_sub(1);
            }
            CandidateState::Sealed => {
                self.sealed_transactions = self.sealed_transactions.saturating_sub(1);
            }
        }
        Ok(entry.payload)
    }

    fn acquire_inspection_lease(&mut self, token: u64) -> Result<u64, i32> {
        if self.registry_id == 0 {
            return Err(LIMIT);
        }
        if self.closing {
            return Err(CLOSED);
        }
        if self.open_inspection_leases >= self.max_inspection_leases {
            return Err(LIMIT);
        }
        let (state, payload) = self.inspect_handle(token)?;
        let tag = self.next_tag()?;
        let (slot_index, reused) = match self.free_lease_slots.pop() {
            Some(index) => (index, true),
            None => {
                if self.lease_slots.len() >= self.max_inspection_leases {
                    return Err(LIMIT);
                }
                (self.lease_slots.len(), false)
            }
        };
        let Some(lease_token) = encode_token(slot_index, KIND_LEASE, self.registry_id, tag) else {
            if reused {
                self.free_lease_slots.push(slot_index);
            }
            return Err(LIMIT);
        };
        let lease_entry = InspectionLeaseEntry {
            tx_token: token,
            state,
            payload,
        };
        if reused {
            if let Some(slot) = self.lease_slots.get_mut(slot_index) {
                slot.tag = tag;
                slot.entry = Some(lease_entry);
            } else {
                return Err(LIMIT);
            }
        } else {
            self.lease_slots.push(InspectionLeaseSlot {
                tag,
                entry: Some(lease_entry),
            });
        }
        self.open_inspection_leases += 1;
        Ok(lease_token)
    }

    fn begin_lease_read(
        &mut self,
        lease_token: u64,
    ) -> Result<(u64, CandidateState, Arc<CandidatePayload>), i32> {
        let (slot_index, tag) =
            decode_token(lease_token, KIND_LEASE, self.registry_id).ok_or(ABSENT)?;
        let slot = self.lease_slots.get(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let entry = slot.entry.as_ref().ok_or(ABSENT)?;
        self.in_flight_inspections += 1;
        Ok((entry.tx_token, entry.state, Arc::clone(&entry.payload)))
    }

    fn finish_inspection(&mut self) {
        self.in_flight_inspections = self.in_flight_inspections.saturating_sub(1);
        let _ = self.drain_if_closing_and_idle();
    }

    fn release_inspection_lease(&mut self, lease_token: u64) -> Result<Arc<CandidatePayload>, i32> {
        let (slot_index, tag) =
            decode_token(lease_token, KIND_LEASE, self.registry_id).ok_or(ABSENT)?;
        let slot = self.lease_slots.get_mut(slot_index).ok_or(ABSENT)?;
        if slot.tag != tag {
            return Err(ABSENT);
        }
        let entry = slot.entry.take().ok_or(ABSENT)?;
        slot.tag = 0;
        self.free_lease_slots.push(slot_index);
        self.open_inspection_leases = self.open_inspection_leases.saturating_sub(1);
        Ok(entry.payload)
    }

    fn close_begin(&mut self) -> Vec<Arc<CandidatePayload>> {
        self.active_closes += 1;
        self.closing = true;
        if let Some(next_epoch) = self.lifecycle_epoch.checked_add(1) {
            self.lifecycle_epoch = next_epoch;
        }
        let mut cancelled = Vec::new();
        for (slot_index, slot) in self.tx_slots.iter_mut().enumerate() {
            let is_prepared = slot
                .entry
                .as_ref()
                .is_some_and(|e| e.state == CandidateState::Prepared);
            if is_prepared && let Some(entry) = slot.entry.take() {
                slot.tag = 0;
                self.free_tx_slots.push(slot_index);
                self.open_transactions = self.open_transactions.saturating_sub(1);
                self.prepared_transactions = self.prepared_transactions.saturating_sub(1);
                cancelled.push(entry.payload);
            }
        }
        cancelled
    }

    fn close_finish(&mut self) -> Result<i32, i32> {
        self.active_closes = self.active_closes.saturating_sub(1);
        if self.drain_if_closing_and_idle()? {
            Ok(OK)
        } else {
            Ok(BUSY)
        }
    }

    fn reopen(&mut self) -> Result<i32, i32> {
        if self.active_closes > 0 || !self.is_drained()? {
            return Ok(BUSY);
        }
        self.closing = false;
        if let Some(next_epoch) = self.lifecycle_epoch.checked_add(1) {
            self.lifecycle_epoch = next_epoch;
        }
        Ok(OK)
    }

    pub fn stats(&self) -> Result<RegistryStats, i32> {
        let metrics = self.metrics_snapshot()?;
        Ok(RegistryStats {
            open_transactions: self.open_transactions as u64,
            prepared_transactions: self.prepared_transactions as u64,
            sealed_transactions: self.sealed_transactions as u64,
            open_inspection_leases: self.open_inspection_leases as u64,
            live_pinned_records: metrics.pinned_records,
            live_pinned_bytes: metrics.pinned_bytes,
            max_transactions: self.max_transactions as u64,
            max_inspection_leases: self.max_inspection_leases as u64,
            max_pinned_bytes: self.max_pinned_bytes,
            closing: self.closing,
        })
    }
}

static REGISTRY: OnceLock<Mutex<CandidateRegistry>> = OnceLock::new();

fn global_registry_cell() -> &'static Mutex<CandidateRegistry> {
    REGISTRY.get_or_init(|| Mutex::new(CandidateRegistry::default()))
}

fn global_registry() -> Result<MutexGuard<'static, CandidateRegistry>, i32> {
    global_registry_cell().lock().map_err(|_| POISONED)
}

struct InspectionGuard {
    registry: &'static Mutex<CandidateRegistry>,
    payload: Option<Arc<CandidatePayload>>,
}

impl Drop for InspectionGuard {
    fn drop(&mut self) {
        // Drop the payload clone FIRST so `active_payloads` decrements before
        // `finish_inspection` checks drain completion.
        drop(self.payload.take());
        if let Ok(mut guard) = self.registry.lock() {
            guard.finish_inspection();
        }
    }
}

struct PrepareGuard<'a> {
    registry: &'a Mutex<CandidateRegistry>,
    active: bool,
}

impl Drop for PrepareGuard<'_> {
    fn drop(&mut self) {
        if self.active
            && let Ok(mut guard) = self.registry.lock()
        {
            guard.finish_in_flight_prepare();
        }
    }
}

struct CloseGuard<'a> {
    registry: &'a Mutex<CandidateRegistry>,
    finished: bool,
}

impl Drop for CloseGuard<'_> {
    fn drop(&mut self) {
        if !self.finished
            && let Ok(mut guard) = self.registry.lock()
        {
            let _ = guard.close_finish();
        }
    }
}

fn drop_and_drain_if_closing(
    registry: &Mutex<CandidateRegistry>,
    payload: Arc<CandidatePayload>,
) -> Result<(), i32> {
    drop(payload);
    let mut guard = registry.lock().map_err(|_| POISONED)?;
    let _ = guard.drain_if_closing_and_idle()?;
    Ok(())
}

fn prepare_in_registry(
    reg: &Mutex<CandidateRegistry>,
    expected_epoch: Option<u64>,
    records: &[CandidateRecordInput<'_>],
) -> Result<u64, i32> {
    if records.len() as u64 > DEFAULT_MAX_CANDIDATE_RECORDS {
        return Err(LIMIT);
    }
    let admission = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.prepare_begin(expected_epoch, records.len())?
    };
    let mut prep_guard = PrepareGuard {
        registry: reg,
        active: true,
    };
    let borrowed: Vec<(master_store::ObjectId, &[u8], u64)> = records
        .iter()
        .map(|r| (r.object, r.key, r.generation))
        .collect();
    let mut budget = admission.remaining_bytes;
    let mut store_result =
        master_store::with_store(|s| s.prepare_private_binding_candidate(&borrowed, budget));
    if store_result.as_ref().err() == Some(&LIMIT) {
        let refresh = {
            let guard = reg.lock().map_err(|_| POISONED)?;
            guard.refresh_prepare_budget(admission.epoch)
        };
        match refresh {
            Ok(Some(fresh_budget)) if fresh_budget > budget => {
                budget = fresh_budget;
                store_result = master_store::with_store(|s| {
                    s.prepare_private_binding_candidate(&borrowed, budget)
                });
            }
            Err(status) => return Err(status),
            _ => {}
        }
    }

    let mut guard = reg.lock().map_err(|_| POISONED)?;
    let token = guard.prepare_finish(admission.epoch, store_result);
    guard.finish_in_flight_prepare();
    prep_guard.active = false;
    token
}

/// Process-wide safe Rust API: prepare a private binding-candidate transaction.
pub fn prepare(records: &[CandidateRecordInput<'_>]) -> Result<u64, i32> {
    prepare_in_registry(global_registry_cell(), None, records)
}

fn inspect_into_capacity(token: u64, capacity: usize) -> Result<(usize, Option<Vec<u8>>), i32> {
    let reg = global_registry_cell();
    let (state, payload) = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.begin_inspect(token)?
    };
    let guard = InspectionGuard {
        registry: reg,
        payload: Some(payload),
    };
    let Some(payload_ref) = guard.payload.as_ref() else {
        return Err(PANIC);
    };
    let required = payload_ref.serialized_len;
    if required > capacity {
        return Ok((required, None));
    }
    let bytes = serialize_candidate(token, state, payload_ref);
    Ok((required, Some(bytes)))
}

/// Process-wide safe Rust API: serialize a prepared or sealed candidate snapshot.
pub fn inspect_bytes(token: u64) -> Result<Vec<u8>, i32> {
    let reg = global_registry_cell();
    let (state, payload) = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.begin_inspect(token)?
    };
    let guard = InspectionGuard {
        registry: reg,
        payload: Some(payload),
    };
    let Some(payload_ref) = guard.payload.as_ref() else {
        return Err(PANIC);
    };
    Ok(serialize_candidate(token, state, payload_ref))
}

/// Process-wide safe Rust API: inspect and decode a prepared or sealed candidate.
pub fn inspect_decoded(token: u64) -> Result<DecodedCandidate, i32> {
    let reg = global_registry_cell();
    let (state, payload) = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.begin_inspect(token)?
    };
    let guard = InspectionGuard {
        registry: reg,
        payload: Some(payload),
    };
    let Some(payload_ref) = guard.payload.as_ref() else {
        return Err(PANIC);
    };
    let records = payload_ref
        .pins
        .iter()
        .map(|pin| DecodedCandidateRecord {
            uuid: pin.object,
            generation: pin.generation,
            key: pin.key.as_bytes().to_vec(),
            data: pin.data.to_vec(),
            recipe: pin.recipe.as_ref().map(|r| r.as_bytes().to_vec()),
            wrapper: pin.wrapper.as_bytes().to_vec(),
            sha256: pin.sha256,
        })
        .collect();
    Ok(DecodedCandidate {
        token,
        state,
        pinned_bytes: payload_ref.pinned_bytes,
        records,
    })
}

/// Process-wide safe Rust API: seal a `Prepared` private candidate. Never
/// writes `Store.objects`.
pub fn commit(token: u64) -> Result<CommitReceipt, i32> {
    let mut guard = global_registry()?;
    guard.commit(token)
}

/// Process-wide safe Rust API: discard a `Prepared` candidate and drop its pins.
pub fn abort(token: u64) -> Result<(), i32> {
    let reg = global_registry_cell();
    let dropped = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.abort(token)?
    };
    drop_and_drain_if_closing(reg, dropped)
}

/// Process-wide safe Rust API: close either `Prepared` or `Sealed` ownership
/// and drain its pins.
pub fn release(token: u64) -> Result<(), i32> {
    let reg = global_registry_cell();
    let dropped = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.release(token)?
    };
    drop_and_drain_if_closing(reg, dropped)
}

/// Process-wide safe Rust API: acquire an inspection lease on `token`.
pub fn acquire_inspection_lease(token: u64) -> Result<u64, i32> {
    let mut guard = global_registry()?;
    guard.acquire_inspection_lease(token)
}

fn read_lease_into_capacity(
    lease_token: u64,
    capacity: usize,
) -> Result<(usize, Option<Vec<u8>>), i32> {
    let reg = global_registry_cell();
    let (tx_token, state, payload) = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.begin_lease_read(lease_token)?
    };
    let guard = InspectionGuard {
        registry: reg,
        payload: Some(payload),
    };
    let Some(payload_ref) = guard.payload.as_ref() else {
        return Err(PANIC);
    };
    let required = payload_ref.serialized_len;
    if required > capacity {
        return Ok((required, None));
    }
    let bytes = serialize_candidate(tx_token, state, payload_ref);
    Ok((required, Some(bytes)))
}

/// Process-wide safe Rust API: read serialized bytes from an inspection lease.
pub fn read_inspection_lease_bytes(lease_token: u64) -> Result<Vec<u8>, i32> {
    let reg = global_registry_cell();
    let (tx_token, state, payload) = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.begin_lease_read(lease_token)?
    };
    let guard = InspectionGuard {
        registry: reg,
        payload: Some(payload),
    };
    let Some(payload_ref) = guard.payload.as_ref() else {
        return Err(PANIC);
    };
    Ok(serialize_candidate(tx_token, state, payload_ref))
}

/// Process-wide safe Rust API: release an inspection lease and drain pins if
/// this was the last reference.
pub fn release_inspection_lease(lease_token: u64) -> Result<(), i32> {
    let reg = global_registry_cell();
    let dropped = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.release_inspection_lease(lease_token)?
    };
    drop_and_drain_if_closing(reg, dropped)
}

/// Process-wide safe Rust API: close the facility (rejects new acquisitions,
/// cancels pending prepared work, returns `Err(BUSY)` while sealed ownership,
/// inspection leases, or in-flight pin references remain).
pub fn close() -> Result<(), i32> {
    let reg = global_registry_cell();
    let cancelled = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        guard.close_begin()
    };
    let mut close_guard = CloseGuard {
        registry: reg,
        finished: false,
    };
    drop(cancelled);
    let status = {
        let mut guard = reg.lock().map_err(|_| POISONED)?;
        let res = guard.close_finish()?;
        close_guard.finished = true;
        res
    };
    if status == OK { Ok(()) } else { Err(status) }
}

/// Process-wide safe Rust API: reopen once drained (`0` transactions, `0`
/// inspection leases, and `0` in-flight pin references).
pub fn reopen() -> Result<(), i32> {
    let status = {
        let mut guard = global_registry()?;
        guard.reopen()?
    };
    if status == OK { Ok(()) } else { Err(status) }
}

/// Process-wide safe Rust API: inspect registry counters and limits.
pub fn stats() -> Result<RegistryStats, i32> {
    let guard = global_registry()?;
    guard.stats()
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
pub extern "C" fn narwhal_binding_switch_prepare_abi() -> u32 {
    ABI_VERSION
}

/// Prepare a private binding-candidate transaction from explicitly supplied
/// records. On success writes a nonzero generation-tagged token to `*token`; on
/// any failure `*token` is untouched and no candidate/pins are retained.
///
/// # Safety
/// - `request` must be non-null, aligned, and address at least an initialized
///   8-byte `{abi_version, record_size}` header; when it matches `ABI_VERSION`
///   and `sizeof(BindingSwitchPrepareRequestV1)`, it must address the full
///   initialized struct.
/// - When `count > 0`, `records` must address `count` aligned, initialized
///   `BindingSwitchCandidateRecordV1` elements, and each record's `key` must
///   address `key_len` readable bytes for this call.
/// - `token` must address one aligned, writable `u64` not overlapping
///   `request`, `records`, or any record's `key` span.
/// - No caller pointer is retained after return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_switch_prepare_prepare_v1(
    request: *const BindingSwitchPrepareRequestV1,
    token: *mut u64,
) -> i32 {
    if !header_span_is_valid(request) || !span_is_valid(token.cast_const(), 1) {
        return INVALID;
    }
    // SAFETY: non-null, aligned; caller guarantees the 8-byte header is
    // initialized and readable without wrap.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION
        || record_size != PREPARE_REQUEST_SIZE
        || !span_is_valid(request, 1)
    {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and `record_size` covers the full struct.
    let req = unsafe { std::ptr::read(request) };
    let Some(expected_bytes) = req.count.checked_mul(CANDIDATE_RECORD_SIZE as u64) else {
        return LIMIT;
    };
    if expected_bytes != req.records_byte_len {
        return INVALID;
    }
    if req.count > DEFAULT_MAX_CANDIDATE_RECORDS {
        return LIMIT;
    }
    let Ok(count) = usize::try_from(req.count) else {
        return LIMIT;
    };
    if !span_is_valid(req.records, count) {
        return INVALID;
    }
    let token_addr = token as usize;
    let token_len = std::mem::size_of::<u64>();
    let records_len_bytes = count * std::mem::size_of::<BindingSwitchCandidateRecordV1>();
    if ranges_overlap(
        token_addr,
        token_len,
        request as usize,
        PREPARE_REQUEST_SIZE as usize,
    ) || ranges_overlap(
        token_addr,
        token_len,
        req.records as usize,
        records_len_bytes,
    ) {
        return INVALID;
    }

    // Capture the lifecycle epoch BEFORE reading candidate records so an
    // in-flight prepare spanning close/reopen always fails CLOSED.
    let start_epoch = match catch_unwind(AssertUnwindSafe(|| {
        let guard = global_registry()?;
        Ok::<_, i32>(guard.lifecycle_epoch())
    })) {
        Ok(Ok(epoch)) => epoch,
        Ok(Err(status)) => return status,
        Err(_) => return PANIC,
    };

    let mut owned_records: Vec<(master_store::ObjectId, Vec<u8>, u64)> = Vec::with_capacity(count);
    let mut seen_objects: HashSet<master_store::ObjectId> = HashSet::with_capacity(count);
    for i in 0..count {
        // SAFETY: `span_is_valid(req.records, count)` verified bounds and alignment.
        let rec_ptr = unsafe { req.records.add(i) };
        // SAFETY: aligned, readable `BindingSwitchCandidateRecordV1` element.
        let (rec_abi, rec_size) = unsafe {
            (
                std::ptr::read_unaligned(rec_ptr.cast::<u32>()),
                std::ptr::read_unaligned(rec_ptr.cast::<u32>().add(1)),
            )
        };
        if rec_abi != ABI_VERSION || rec_size != CANDIDATE_RECORD_SIZE {
            return INVALID;
        }
        // SAFETY: validated record ABI and size above.
        let rec = unsafe { std::ptr::read(rec_ptr) };
        if rec.object == [0; 16] || !seen_objects.insert(rec.object) || rec.generation == 0 {
            return INVALID;
        }
        if rec.key_len == 0 || rec.key_len > MAX_KEY_BYTES {
            return INVALID;
        }
        let Ok(key_len) = usize::try_from(rec.key_len) else {
            return INVALID;
        };
        if rec.key.is_null() || !span_is_valid(rec.key, key_len) {
            return INVALID;
        }
        if ranges_overlap(token_addr, token_len, rec.key as usize, key_len) {
            return INVALID;
        }
        // SAFETY: `rec.key` is non-null and `span_is_valid` verified `key_len` bytes.
        let key_slice = unsafe { std::slice::from_raw_parts(rec.key, key_len) };
        if !key_slice.iter().all(|b| b.is_ascii_graphic()) {
            return INVALID;
        }
        owned_records.push((rec.object, key_slice.to_vec(), rec.generation));
    }

    match catch_unwind(AssertUnwindSafe(|| {
        let inputs: Vec<CandidateRecordInput<'_>> = owned_records
            .iter()
            .map(|(obj, key, generation)| CandidateRecordInput {
                object: *obj,
                key: key.as_slice(),
                generation: *generation,
            })
            .collect();
        prepare_in_registry(global_registry_cell(), Some(start_epoch), &inputs)
    })) {
        Ok(Ok(value)) => {
            // SAFETY: caller provided one aligned, exclusive `u64`.
            unsafe { *token = value };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Inspect a `Prepared` or `Sealed` private candidate as little-endian
/// serialized records. Returns the required byte length (>= 48), copying only
/// when `required <= capacity`. Insufficient capacity (including a null/0 query)
/// avoids serialization allocation and leaves `output` byte-for-byte untouched.
/// Unknown/released/aborted/closed tokens return a negated status (`-1` `ABSENT`).
///
/// # Safety
/// `output` must address `capacity` writable bytes (or be null with
/// `capacity == 0` for a length query).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_switch_prepare_inspect_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(INVALID as i64);
    }
    if !span_is_valid(output.cast_const(), capacity) {
        return -(INVALID as i64);
    }
    match catch_unwind(AssertUnwindSafe(|| inspect_into_capacity(token, capacity))) {
        Ok(Ok((required, Some(bytes)))) => {
            if !bytes.is_empty() && bytes.len() <= capacity {
                // SAFETY: capacity verified and output validated exclusive.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            required as i64
        }
        Ok(Ok((required, None))) => required as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Seal a `Prepared` private candidate for inspection/ownership transfer. Never
/// swaps, clears, restores, or publishes to `Store.objects`. Writes the commit
/// receipt on success; leaves `*receipt` untouched on refusal.
///
/// # Safety
/// `receipt` must be non-null, aligned, and initialized with `{abi_version = 1,
/// record_size = sizeof(BindingSwitchCommitReceiptV1)}`, and writable for the
/// full struct.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_switch_prepare_commit_v1(
    token: u64,
    receipt: *mut BindingSwitchCommitReceiptV1,
) -> i32 {
    let receipt_const = receipt.cast_const();
    if !header_span_is_valid(receipt_const) {
        return INVALID;
    }
    // SAFETY: non-null, aligned; caller initialized the 8-byte header.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(receipt_const.cast::<u32>()),
            std::ptr::read_unaligned(receipt_const.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION
        || record_size != COMMIT_RECEIPT_SIZE
        || !span_is_valid(receipt_const, 1)
    {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| commit(token))) {
        Ok(Ok(summary)) => {
            let out = BindingSwitchCommitReceiptV1 {
                abi_version: ABI_VERSION,
                record_size: COMMIT_RECEIPT_SIZE,
                token: summary.token,
                record_count: summary.record_count,
                pinned_bytes: summary.pinned_bytes,
            };
            // SAFETY: caller provided one aligned, exclusive writable struct.
            unsafe { std::ptr::write(receipt, out) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Discard a `Prepared` candidate and drop its transaction pins. Refuses
/// unknown/stale tokens (`1` `ABSENT`) and already-sealed tokens (`17`
/// `ALREADY_SEALED`).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_binding_switch_prepare_abort_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| abort(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Close either `Prepared` or `Sealed` candidate ownership and drain its
/// transaction pins. Rejects stale/unknown tokens (`1` `ABSENT`).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_binding_switch_prepare_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Acquire an inspection lease on a `Prepared` or `Sealed` transaction `token`.
/// On success writes a nonzero generation-tagged lease token to `*lease_token`.
///
/// # Safety
/// `lease_token` must address one aligned, writable `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_switch_prepare_inspect_lease_acquire_v1(
    token: u64,
    lease_token: *mut u64,
) -> i32 {
    if !span_is_valid(lease_token.cast_const(), 1) {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| acquire_inspection_lease(token))) {
        Ok(Ok(value)) => {
            // SAFETY: caller provided one aligned, exclusive `u64`.
            unsafe { *lease_token = value };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read serialized candidate bytes from an open inspection lease. Follows the
/// same caller-capacity / zero-allocation probe / untouched-output contract as
/// `inspect_v1`.
///
/// # Safety
/// `output` must address `capacity` writable bytes (or be null with
/// `capacity == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_switch_prepare_inspect_lease_read_v1(
    lease_token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(INVALID as i64);
    }
    if !span_is_valid(output.cast_const(), capacity) {
        return -(INVALID as i64);
    }
    match catch_unwind(AssertUnwindSafe(|| {
        read_lease_into_capacity(lease_token, capacity)
    })) {
        Ok(Ok((required, Some(bytes)))) => {
            if !bytes.is_empty() && bytes.len() <= capacity {
                // SAFETY: capacity verified and output validated exclusive.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            required as i64
        }
        Ok(Ok((required, None))) => required as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Release an open inspection lease and drain its pins when it was the final
/// reference. Rejects stale/unknown lease tokens (`1` `ABSENT`).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_binding_switch_prepare_inspect_lease_release_v1(lease_token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release_inspection_lease(lease_token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Initiate close-and-drain: rejects new preparations and inspection-lease
/// acquisitions (`16` `CLOSED`), cancels pending `Prepared` transactions, and
/// returns `15` `BUSY` while any `Sealed` transaction, open inspection lease,
/// or in-flight pin reference remains; returns `0` `OK` once drained.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_binding_switch_prepare_close_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(close)) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Reopen the facility once drained (`0` transactions, `0` inspection leases,
/// and `0` in-flight pin references). Returns `15` `BUSY` if any remain open.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_binding_switch_prepare_reopen_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(reopen)) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read registry accounting statistics.
///
/// # Safety
/// `stats_out` must be non-null, aligned, and initialized with `{abi_version = 1,
/// record_size = sizeof(BindingSwitchPrepareStatsV1)}`, and writable for the
/// full struct.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_switch_prepare_stats_v1(
    stats_out: *mut BindingSwitchPrepareStatsV1,
) -> i32 {
    let stats_const = stats_out.cast_const();
    if !header_span_is_valid(stats_const) {
        return INVALID;
    }
    // SAFETY: non-null, aligned; caller initialized the 8-byte header.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(stats_const.cast::<u32>()),
            std::ptr::read_unaligned(stats_const.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != STATS_SIZE || !span_is_valid(stats_const, 1) {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(stats)) {
        Ok(Ok(s)) => {
            let out = BindingSwitchPrepareStatsV1 {
                abi_version: ABI_VERSION,
                record_size: STATS_SIZE,
                open_transactions: s.open_transactions,
                prepared_transactions: s.prepared_transactions,
                sealed_transactions: s.sealed_transactions,
                open_inspection_leases: s.open_inspection_leases,
                live_pinned_records: s.live_pinned_records,
                live_pinned_bytes: s.live_pinned_bytes,
                max_transactions: s.max_transactions,
                max_inspection_leases: s.max_inspection_leases,
                max_pinned_bytes: s.max_pinned_bytes,
                closing: u32::from(s.closing),
                reserved: 0,
            };
            // SAFETY: caller provided one aligned, exclusive writable struct.
            unsafe { std::ptr::write(stats_out, out) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master_store::{self, ObjectId};
    use std::mem::{offset_of, size_of};

    #[test]
    fn c_abi_struct_layouts_match_header_contract() {
        assert_eq!(size_of::<BindingSwitchCandidateRecordV1>(), 48);
        assert_eq!(offset_of!(BindingSwitchCandidateRecordV1, abi_version), 0);
        assert_eq!(offset_of!(BindingSwitchCandidateRecordV1, record_size), 4);
        assert_eq!(offset_of!(BindingSwitchCandidateRecordV1, object), 8);
        assert_eq!(offset_of!(BindingSwitchCandidateRecordV1, generation), 24);
        assert_eq!(offset_of!(BindingSwitchCandidateRecordV1, key), 32);
        assert_eq!(offset_of!(BindingSwitchCandidateRecordV1, key_len), 40);

        assert_eq!(size_of::<BindingSwitchPrepareRequestV1>(), 32);
        assert_eq!(offset_of!(BindingSwitchPrepareRequestV1, abi_version), 0);
        assert_eq!(offset_of!(BindingSwitchPrepareRequestV1, record_size), 4);
        assert_eq!(offset_of!(BindingSwitchPrepareRequestV1, count), 8);
        assert_eq!(offset_of!(BindingSwitchPrepareRequestV1, records), 16);
        assert_eq!(
            offset_of!(BindingSwitchPrepareRequestV1, records_byte_len),
            24
        );

        assert_eq!(size_of::<BindingSwitchCommitReceiptV1>(), 32);
        assert_eq!(offset_of!(BindingSwitchCommitReceiptV1, abi_version), 0);
        assert_eq!(offset_of!(BindingSwitchCommitReceiptV1, record_size), 4);
        assert_eq!(offset_of!(BindingSwitchCommitReceiptV1, token), 8);
        assert_eq!(offset_of!(BindingSwitchCommitReceiptV1, record_count), 16);
        assert_eq!(offset_of!(BindingSwitchCommitReceiptV1, pinned_bytes), 24);

        assert_eq!(size_of::<BindingSwitchPrepareStatsV1>(), 88);
        assert_eq!(offset_of!(BindingSwitchPrepareStatsV1, abi_version), 0);
        assert_eq!(offset_of!(BindingSwitchPrepareStatsV1, record_size), 4);
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, open_transactions),
            8
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, prepared_transactions),
            16
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, sealed_transactions),
            24
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, open_inspection_leases),
            32
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, live_pinned_records),
            40
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, live_pinned_bytes),
            48
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, max_transactions),
            56
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, max_inspection_leases),
            64
        );
        assert_eq!(
            offset_of!(BindingSwitchPrepareStatsV1, max_pinned_bytes),
            72
        );
        assert_eq!(offset_of!(BindingSwitchPrepareStatsV1, closing), 80);
        assert_eq!(offset_of!(BindingSwitchPrepareStatsV1, reserved), 84);
    }

    #[test]
    fn token_scope_rejects_cross_registry_and_cross_kind() {
        let mut reg_a = CandidateRegistry::with_limits(8, 8, 1024).unwrap();
        let mut reg_b = CandidateRegistry::with_limits(8, 8, 1024).unwrap();
        let adm_a = reg_a.prepare_begin(None, 0).unwrap();
        let tok_a = reg_a.prepare_finish(adm_a.epoch, Ok(Vec::new())).unwrap();
        reg_a.finish_in_flight_prepare();

        assert_eq!(reg_b.inspect_handle(tok_a).err(), Some(ABSENT));
        assert_eq!(reg_b.commit(tok_a).err(), Some(ABSENT));
        assert_eq!(reg_b.release(tok_a).err(), Some(ABSENT));
        let lease_a = reg_a.acquire_inspection_lease(tok_a).unwrap();
        assert_eq!(reg_a.inspect_handle(lease_a).err(), Some(ABSENT));
        assert_eq!(reg_a.commit(lease_a).err(), Some(ABSENT));
        assert_eq!(reg_a.release(lease_a).err(), Some(ABSENT));
        assert_eq!(reg_a.begin_lease_read(tok_a).err(), Some(ABSENT));
        assert_eq!(reg_b.release_inspection_lease(lease_a).err(), Some(ABSENT));

        drop(reg_a.release_inspection_lease(lease_a).unwrap());
        drop(reg_a.release(tok_a).unwrap());
    }

    #[test]
    fn in_flight_prepare_keeps_close_busy_and_rejects_closed_after_reopen() {
        let mut reg = CandidateRegistry::with_limits(8, 8, 1024).unwrap();
        let adm = reg.prepare_begin(None, 0).unwrap();

        // While prepare is in-flight, close and reopen stay BUSY.
        let cancelled = reg.close_begin();
        drop(cancelled);
        assert_eq!(reg.close_finish().unwrap(), BUSY);
        assert_eq!(reg.reopen().unwrap(), BUSY);

        assert_eq!(
            reg.prepare_finish(adm.epoch, Ok(Vec::new())).err(),
            Some(CLOSED)
        );
        // Even if Store returned ABSENT, CLOSED wins because epoch changed.
        assert_eq!(
            reg.prepare_finish(adm.epoch, Err(ABSENT)).err(),
            Some(CLOSED)
        );
        reg.finish_in_flight_prepare();

        assert_eq!(reg.reopen().unwrap(), OK);
    }

    #[test]
    fn reopen_stays_busy_while_close_is_in_progress() {
        let mut reg = CandidateRegistry::with_limits(8, 8, 1024).unwrap();
        let cancelled = reg.close_begin();
        drop(cancelled);
        assert_eq!(reg.reopen().unwrap(), BUSY);
        assert_eq!(reg.close_finish().unwrap(), OK);
        assert_eq!(reg.reopen().unwrap(), OK);
    }

    #[test]
    fn close_and_reopen_stay_busy_while_in_flight_inspection_holds_pins() {
        let mut store = master_store::Store::default();
        let (g, _) = store.put(b"k1", &[1, 2, 3, 4], b"TopoDS_Shape").unwrap();
        let id: ObjectId = [7u8; 16];

        let mut reg = CandidateRegistry::with_limits(8, 8, 1024).unwrap();
        let adm = reg.prepare_begin(None, 1).unwrap();
        let pins = store
            .prepare_private_binding_candidate(&[(id, b"k1", g)], u64::MAX)
            .unwrap();
        let tok = reg.prepare_finish(adm.epoch, Ok(pins)).unwrap();
        reg.finish_in_flight_prepare();

        let (_state, in_flight_payload) = reg.begin_inspect(tok).unwrap();

        let cancelled = reg.close_begin();
        drop(cancelled);
        assert_eq!(reg.close_finish().unwrap(), BUSY);
        assert_eq!(reg.reopen().unwrap(), BUSY);

        drop(in_flight_payload);
        reg.finish_inspection();
        assert_eq!(reg.close_finish().unwrap(), OK);
        assert_eq!(reg.reopen().unwrap(), OK);
    }

    #[test]
    fn isolated_registry_bounds_record_cap_and_slot_reuse_tag_invalidation() {
        let mut store = master_store::Store::default();
        let (g, _) = store.put(b"k1", &[1, 2, 3, 4], b"TopoDS_Shape").unwrap();
        let id1: ObjectId = [9u8; 16];
        let id2: ObjectId = [10u8; 16];

        let mut reg = CandidateRegistry::with_full_limits(2, 1, 2, 8).unwrap();
        let ep1 = reg.prepare_begin(None, 1).unwrap();
        let pins1 = store
            .prepare_private_binding_candidate(&[(id1, b"k1", g)], u64::MAX)
            .unwrap();
        let t1 = reg.prepare_finish(ep1.epoch, Ok(pins1)).unwrap();
        reg.finish_in_flight_prepare();

        let ep2 = reg.prepare_begin(None, 1).unwrap();
        let pins2 = store
            .prepare_private_binding_candidate(&[(id1, b"k1", g)], u64::MAX)
            .unwrap();
        let t2 = reg.prepare_finish(ep2.epoch, Ok(pins2)).unwrap();
        reg.finish_in_flight_prepare();

        // Transaction count limit (max 2).
        assert_eq!(reg.prepare_begin(None, 0).err(), Some(LIMIT));

        // Release t1, then reuse its slot; stale t1 must stay dead.
        drop(reg.release(t1).unwrap());
        // Live record cap (max 2): t2 holds 1 record, so preparing 2 records exceeds 2.
        assert_eq!(reg.prepare_begin(None, 2).err(), Some(LIMIT));
        // Even if prepare_begin passed before t2, prepare_finish enforces live-record cap.
        let ep_over = reg.prepare_begin(None, 1).unwrap();
        let pins_over = store
            .prepare_private_binding_candidate(&[(id1, b"k1", g), (id2, b"k1", g)], u64::MAX)
            .unwrap();
        assert_eq!(
            reg.prepare_finish(ep_over.epoch, Ok(pins_over)).err(),
            Some(LIMIT)
        );
        reg.finish_in_flight_prepare();

        let ep3 = reg.prepare_begin(None, 1).unwrap();
        let pins3 = store
            .prepare_private_binding_candidate(&[(id1, b"k1", g)], u64::MAX)
            .unwrap();
        let t3 = reg.prepare_finish(ep3.epoch, Ok(pins3)).unwrap();
        reg.finish_in_flight_prepare();
        assert_ne!(t3, t1);
        assert_eq!(reg.inspect_handle(t1).err(), Some(ABSENT));
        assert_eq!(reg.commit(t1).err(), Some(ABSENT));
        assert_eq!(reg.abort(t1).err(), Some(ABSENT));
        assert_eq!(reg.release(t1).err(), Some(ABSENT));

        // Pinned-bytes limit (4 + 4 = 8 used; adding 5 bytes exceeds 8).
        drop(reg.release(t2).unwrap());
        let (g_big, _) = store.put(b"k2", &[9; 5], b"TopoDS_Shape").unwrap();
        let ep5 = reg.prepare_begin(None, 1).unwrap();
        let pins5 = store
            .prepare_private_binding_candidate(&[(id1, b"k2", g_big)], u64::MAX)
            .unwrap();
        assert_eq!(reg.prepare_finish(ep5.epoch, Ok(pins5)).err(), Some(LIMIT));
        reg.finish_in_flight_prepare();

        // Lease limit (max 1).
        let l1 = reg.acquire_inspection_lease(t3).unwrap();
        assert_eq!(reg.acquire_inspection_lease(t3).err(), Some(LIMIT));
        drop(reg.release_inspection_lease(l1).unwrap());
        drop(reg.release(t3).unwrap());
    }
}
