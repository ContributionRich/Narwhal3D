// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 resources (#671): exact embedded-file/image bundles with bounded ownership.
//!
//! OURS policy:
//! - Rust owns byte admission, identity/reference records, SHA-256 payload digests,
//!   and C output lifetimes (`narwhal_resource_bundle_*_v1`).
//! - C++ (`resource_bundle.cpp`) owns `ON_EmbeddedFile` / `ON_Bitmap` / `ONX_Model`
//!   operations without requiring CPython initialization.
//! - Neither layer reads arbitrary external filesystem paths to satisfy a missing
//!   resource; every referenced resource must be carried in the bundle itself.
//! - Every operation validates ABI metadata, spans, aliasing, UTF-8, UUIDs, flags,
//!   archive families, userdata refusal, and aggregate byte budgets BEFORE copying
//!   or hashing payloads, creating any token, or writing caller buffers.
//! - `close_v1` rejects new acquisitions (`CLOSED`), cancels live pending work,
//!   advances the lifecycle epoch so pre-close staging cannot publish after reopen,
//!   and returns `BUSY` while any lease or active reader remains (retain/retry, never
//!   free under live leases) until drained via `release_v1`.

use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
};

pub const ABI_VERSION: u32 = 1;
pub const MAGIC: &[u8; 8] = b"NWRESB01";
pub const HEADER_SIZE: usize = 64;
pub const ENTRY_PREFIX_SIZE: usize = 112;
pub const REF_PREFIX_SIZE: usize = 80;

pub const RECORD_ENTRY: u32 = 1;
pub const RECORD_REF: u32 = 2;

pub const KIND_EMBEDDED_FILE: u32 = 1;
pub const KIND_IMAGE: u32 = 2;

pub const FLAG_HAS_USERDATA: u32 = 1 << 0;
pub const FLAG_ERROR_STATE: u32 = 1 << 1;
pub const FLAG_NAME_IS_SET: u32 = 1 << 2;

pub const ARCHIVE_LOADED: u32 = 0;
pub const ARCHIVE_V5: u32 = 5;
pub const ARCHIVE_V8: u32 = 8;
pub const ARCHIVE_V80: u32 = 80;

pub const REF_MATERIAL_BITMAP: u32 = 1;
pub const REF_RENDER_CONTENT_TEXTURE: u32 = 2;
pub const REF_IMAGE_COMPONENT: u32 = 3;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const STALE: i32 = 2;
pub const INVALID: i32 = 3;
pub const UNSUPPORTED: i32 = 4;
pub const LIMIT: i32 = 5;
pub const BUSY: i32 = 6;
pub const CLOSED: i32 = 7;
pub const CANCELLED: i32 = 8;
pub const PANIC: i32 = 9;
pub const POISONED: i32 = 10;

pub const LIFECYCLE_OPEN: u32 = 0;
pub const LIFECYCLE_CLOSING: u32 = 1;
pub const LIFECYCLE_CLOSED: u32 = 2;

// OURS: admission bounds for embedded-file/image resource bundles.
pub const MAX_ENTRIES: u64 = 4096;
pub const MAX_REFS: u64 = 16384;
pub const MAX_NAME_BYTES: usize = 4096;
pub const MAX_OPEN_BUNDLES: usize = 256;
pub const DEFAULT_BUNDLE_BUDGET: u64 = 128 * 1024 * 1024;
pub const HARD_MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ResourceEntryInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub resource_kind: u32,
    pub flags: u32,
    pub index: i32,
    pub archive_family: u32,
    pub id: [u8; 16],
    pub compressed_length: u64,
    pub component_name: *const u8,
    pub component_name_len: u64,
    pub filename: *const u8,
    pub filename_len: u64,
    pub payload: *const u8,
    pub payload_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ResourceRefInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub ref_kind: u32,
    pub flags: u32,
    pub owner_index: i32,
    pub resource_index: i32,
    pub owner_id: [u8; 16],
    pub resource_id: [u8; 16],
    pub slot_name: *const u8,
    pub slot_name_len: u64,
    pub texture_filename: *const u8,
    pub texture_filename_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ResourceBundleExtractV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub budget_bytes: u64,
    pub entries: *const ResourceEntryInputV1,
    pub entry_count: u64,
    pub entries_byte_len: u64,
    pub references: *const ResourceRefInputV1,
    pub reference_count: u64,
    pub references_byte_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ResourceBundleReplaceV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub source_token: u64,
    pub budget_bytes: u64,
    pub replacements: *const ResourceEntryInputV1,
    pub replacement_count: u64,
    pub replacements_byte_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceBundleStatsV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub lifecycle: u32,
    pub reserved: u32,
    pub active_bundles: u64,
    pub total_bytes: u64,
    pub budget_bytes: u64,
    pub next_generation: u64,
}

const ENTRY_INPUT_SIZE: u32 = std::mem::size_of::<ResourceEntryInputV1>() as u32;
const REF_INPUT_SIZE: u32 = std::mem::size_of::<ResourceRefInputV1>() as u32;
const EXTRACT_SIZE: u32 = std::mem::size_of::<ResourceBundleExtractV1>() as u32;
const REPLACE_SIZE: u32 = std::mem::size_of::<ResourceBundleReplaceV1>() as u32;
const STATS_SIZE: u32 = std::mem::size_of::<ResourceBundleStatsV1>() as u32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceEntry {
    pub resource_kind: u32,
    pub flags: u32,
    pub index: i32,
    pub archive_family: u32,
    pub id: [u8; 16],
    pub compressed_length: u64,
    pub component_name: String,
    pub filename: String,
    pub payload: Vec<u8>,
    pub payload_sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceRef {
    pub ref_kind: u32,
    pub owner_index: i32,
    pub resource_index: i32,
    pub owner_id: [u8; 16],
    pub resource_id: [u8; 16],
    pub slot_name: String,
    pub texture_filename: String,
}

/// Opaque, non-cloneable read lease tied to a single reader acquisition.
/// Releases the original acquisition's reader count automatically on drop
/// (or via explicit `release_read`), preventing dropped tickets from pinning
/// a bundle or releasing a different store's token.
pub struct ReadTicket {
    bytes: Arc<[u8]>,
    active_reads: Arc<AtomicUsize>,
    released: bool,
}

impl ReadTicket {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn release_lease(&mut self) {
        if !self.released {
            self.released = true;
            self.active_reads.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for ReadTicket {
    fn drop(&mut self) {
        self.release_lease();
    }
}

/// Store retains a single backing `Arc<[u8]>` per bundle so memory accounting
/// (`total_bytes`) matches retained payload memory 1:1.
struct Bundle {
    serialized: Arc<[u8]>,
    cancelled: bool,
    active_reads: Arc<AtomicUsize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Open,
    Closing,
    Closed,
}

impl Lifecycle {
    fn code(self) -> u32 {
        match self {
            Lifecycle::Open => LIFECYCLE_OPEN,
            Lifecycle::Closing => LIFECYCLE_CLOSING,
            Lifecycle::Closed => LIFECYCLE_CLOSED,
        }
    }
}

pub struct BundleStore {
    lifecycle: Lifecycle,
    epoch: u64,
    next_generation: u64,
    total_bytes: u64,
    reserved_bytes: u64,
    hard_total_budget: u64,
    bundles: HashMap<u64, Bundle>,
}

impl Default for BundleStore {
    fn default() -> Self {
        Self::new(HARD_MAX_TOTAL_BYTES)
    }
}

impl BundleStore {
    pub fn new(hard_total_budget: u64) -> Self {
        Self {
            lifecycle: Lifecycle::Open,
            epoch: 1,
            next_generation: 1,
            total_bytes: 0,
            reserved_bytes: 0,
            hard_total_budget,
            bundles: HashMap::new(),
        }
    }

    fn resolve_token_mut(&mut self, token: u64) -> Result<&mut Bundle, i32> {
        if token == 0 {
            return Err(INVALID);
        }
        if token >= self.next_generation {
            return Err(ABSENT);
        }
        self.bundles.get_mut(&token).ok_or(STALE)
    }

    fn resolve_token(&self, token: u64) -> Result<&Bundle, i32> {
        if token == 0 {
            return Err(INVALID);
        }
        if token >= self.next_generation {
            return Err(ABSENT);
        }
        self.bundles.get(&token).ok_or(STALE)
    }

    fn available_budget(&self) -> u64 {
        self.hard_total_budget
            .saturating_sub(self.total_bytes.saturating_add(self.reserved_bytes))
    }

    fn current_open_epoch(&self) -> Result<(u64, u64), i32> {
        if self.lifecycle != Lifecycle::Open {
            return Err(CLOSED);
        }
        Ok((self.epoch, self.available_budget()))
    }

    fn reserve_staging(&mut self, expected_epoch: Option<u64>, bytes: u64) -> Result<u64, i32> {
        if self.lifecycle != Lifecycle::Open {
            return Err(CLOSED);
        }
        if let Some(ep) = expected_epoch {
            if self.epoch != ep {
                return Err(CLOSED);
            }
        }
        if self.bundles.len() >= MAX_OPEN_BUNDLES {
            return Err(LIMIT);
        }
        if bytes > self.available_budget() {
            return Err(LIMIT);
        }
        self.reserved_bytes = self.reserved_bytes.checked_add(bytes).ok_or(LIMIT)?;
        Ok(self.epoch)
    }

    fn release_reservation(&mut self, bytes: u64) {
        self.reserved_bytes = self.reserved_bytes.saturating_sub(bytes);
    }

    pub fn extract(
        &mut self,
        entries: Vec<ResourceEntry>,
        references: Vec<ResourceRef>,
        budget_bytes: u64,
    ) -> Result<u64, i32> {
        let epoch = self.epoch;
        self.extract_at_epoch(entries, references, budget_bytes, epoch)
    }

    fn extract_at_epoch(
        &mut self,
        mut entries: Vec<ResourceEntry>,
        references: Vec<ResourceRef>,
        budget_bytes: u64,
        expected_epoch: u64,
    ) -> Result<u64, i32> {
        if self.lifecycle != Lifecycle::Open || self.epoch != expected_epoch {
            return Err(CLOSED);
        }
        let budget = resolve_bundle_budget(budget_bytes)?;
        let mut predicted: u64 = HEADER_SIZE as u64;
        for entry in &entries {
            let sz = entry_record_size(
                entry.component_name.len(),
                entry.filename.len(),
                entry.payload.len(),
            )?;
            predicted = predicted.checked_add(sz).ok_or(LIMIT)?;
        }
        for reference in &references {
            let sz = ref_record_size(reference.slot_name.len(), reference.texture_filename.len())?;
            predicted = predicted.checked_add(sz).ok_or(LIMIT)?;
        }
        if predicted > budget || predicted > self.available_budget() {
            return Err(LIMIT);
        }
        validate_and_normalize_bundle(&mut entries, &references)?;
        self.admit_bundle(0, &entries, &references, budget)
    }

    pub fn replace(
        &mut self,
        source_token: u64,
        replacements: Vec<ResourceEntry>,
        budget_bytes: u64,
    ) -> Result<u64, i32> {
        let epoch = self.epoch;
        self.replace_at_epoch(source_token, replacements, budget_bytes, epoch)
    }

    fn replace_at_epoch(
        &mut self,
        source_token: u64,
        mut replacements: Vec<ResourceEntry>,
        budget_bytes: u64,
        expected_epoch: u64,
    ) -> Result<u64, i32> {
        if self.lifecycle != Lifecycle::Open || self.epoch != expected_epoch {
            return Err(CLOSED);
        }
        let budget = resolve_bundle_budget(budget_bytes)?;
        let shapes: Vec<ReplacementShape<'_>> = replacements
            .iter()
            .map(|r| ReplacementShape {
                id: r.id,
                resource_kind: r.resource_kind,
                index: r.index,
                component_name_len: r.component_name.len(),
                filename_len: r.filename.len(),
                filename_bytes: r.filename.as_bytes(),
                payload_len: r.payload.len(),
            })
            .collect();
        let (_, predicted) = self.measure_replace_total(source_token, &shapes, budget)?;
        if predicted > self.available_budget() {
            return Err(LIMIT);
        }
        let replace_ids: HashSet<[u8; 16]> = replacements.iter().map(|r| r.id).collect();
        let (base_entries, base_refs) =
            self.decode_source_skipping_payloads(source_token, Some(&replace_ids))?;
        for item in &mut replacements {
            item.payload_sha256 = Sha256::digest(&item.payload).into();
        }
        let (mut merged_entries, merged_refs) =
            apply_replacements(base_entries, base_refs, replacements)?;
        validate_and_normalize_bundle(&mut merged_entries, &merged_refs)?;
        self.admit_bundle(source_token, &merged_entries, &merged_refs, budget)
    }

    fn decode_source_skipping_payloads(
        &self,
        source_token: u64,
        skip_ids: Option<&HashSet<[u8; 16]>>,
    ) -> Result<(Vec<ResourceEntry>, Vec<ResourceRef>), i32> {
        let source = self.resolve_token(source_token)?;
        if source.cancelled {
            return Err(CANCELLED);
        }
        decode_serialized_bundle_skipping(&source.serialized, skip_ids)
    }

    fn measure_replace_total(
        &self,
        source_token: u64,
        replacement_shapes: &[ReplacementShape<'_>],
        bundle_budget: u64,
    ) -> Result<(u64, u64), i32> {
        if self.lifecycle != Lifecycle::Open {
            return Err(CLOSED);
        }
        if self.bundles.len() >= MAX_OPEN_BUNDLES {
            return Err(LIMIT);
        }
        let source = self.resolve_token(source_token)?;
        if source.cancelled {
            return Err(CANCELLED);
        }
        let shape = inspect_serialized_bundle_shape(&source.serialized)?;
        let mut seen: HashSet<[u8; 16]> = HashSet::with_capacity(replacement_shapes.len());
        let mut renamed_len: HashMap<[u8; 16], usize> = HashMap::new();
        let mut merged_entries_bytes = shape.entries_total_bytes;

        for rep in replacement_shapes {
            if !seen.insert(rep.id) {
                return Err(INVALID);
            }
            let existing = shape.entries_by_id.get(&rep.id).ok_or(ABSENT)?;
            if existing.resource_kind != rep.resource_kind || existing.index != rep.index {
                return Err(INVALID);
            }
            let new_sz =
                entry_record_size(rep.component_name_len, rep.filename_len, rep.payload_len)?;
            merged_entries_bytes = merged_entries_bytes
                .checked_sub(existing.record_size)
                .and_then(|n| n.checked_add(new_sz))
                .ok_or(LIMIT)?;
            let old_filename = source
                .serialized
                .get(existing.filename_start..existing.filename_end)
                .ok_or(INVALID)?;
            if old_filename != rep.filename_bytes {
                renamed_len.insert(rep.id, rep.filename_len);
            }
        }

        let mut merged_refs_bytes = shape.refs_total_bytes;
        if !renamed_len.is_empty() {
            for (resource_id, old_tex_len) in &shape.ref_shapes {
                if let Some(&new_tex_len) = renamed_len.get(resource_id) {
                    merged_refs_bytes = merged_refs_bytes
                        .checked_sub(*old_tex_len as u64)
                        .and_then(|n| n.checked_add(new_tex_len as u64))
                        .ok_or(LIMIT)?;
                }
            }
        }

        let total = (HEADER_SIZE as u64)
            .checked_add(merged_entries_bytes)
            .and_then(|n| n.checked_add(merged_refs_bytes))
            .ok_or(LIMIT)?;
        if total > bundle_budget {
            return Err(LIMIT);
        }
        Ok((self.epoch, total))
    }

    fn preflight_and_reserve_replace(
        &mut self,
        source_token: u64,
        replacement_shapes: &[ReplacementShape<'_>],
        bundle_budget: u64,
    ) -> Result<(u64, u64), i32> {
        let (_, total) =
            self.measure_replace_total(source_token, replacement_shapes, bundle_budget)?;
        let epoch = self.reserve_staging(None, total)?;
        Ok((epoch, total))
    }

    fn admit_bundle(
        &mut self,
        source_token: u64,
        entries: &[ResourceEntry],
        references: &[ResourceRef],
        bundle_budget: u64,
    ) -> Result<u64, i32> {
        if self.bundles.len() >= MAX_OPEN_BUNDLES {
            return Err(LIMIT);
        }
        let token = self.next_generation;
        if token == 0 {
            return Err(LIMIT);
        }
        let next_gen = token.checked_add(1).ok_or(LIMIT)?;
        let bytes = serialize_bundle(token, source_token, entries, references, bundle_budget)?;
        let size = bytes.len() as u64;
        let new_total = self
            .total_bytes
            .checked_add(self.reserved_bytes)
            .and_then(|n| n.checked_add(size))
            .ok_or(LIMIT)?;
        if new_total > self.hard_total_budget {
            return Err(LIMIT);
        }
        self.next_generation = next_gen;
        self.total_bytes = self.total_bytes.saturating_add(size);
        self.bundles.insert(
            token,
            Bundle {
                serialized: Arc::from(bytes),
                cancelled: false,
                active_reads: Arc::new(AtomicUsize::new(0)),
            },
        );
        Ok(token)
    }

    pub fn acquire_read(&mut self, token: u64) -> Result<ReadTicket, i32> {
        let bundle = self.resolve_token(token)?;
        if bundle.cancelled {
            return Err(CANCELLED);
        }
        let prev = bundle.active_reads.fetch_add(1, Ordering::AcqRel);
        if prev > usize::MAX / 2 {
            bundle.active_reads.fetch_sub(1, Ordering::AcqRel);
            return Err(LIMIT);
        }
        Ok(ReadTicket {
            bytes: bundle.serialized.clone(),
            active_reads: bundle.active_reads.clone(),
            released: false,
        })
    }

    /// Consume a `ReadTicket` explicitly; its `Drop` implementation releases
    /// the original acquisition's reader count (never another store's).
    pub fn release_read(&mut self, mut ticket: ReadTicket) {
        ticket.release_lease();
    }

    pub fn release(&mut self, token: u64) -> Result<(), i32> {
        let active_reads = self
            .resolve_token(token)?
            .active_reads
            .load(Ordering::Acquire);
        if active_reads > 0 {
            return Err(BUSY);
        }
        if let Some(removed) = self.bundles.remove(&token) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(removed.serialized.len() as u64);
        }
        Ok(())
    }

    pub fn cancel(&mut self, token: u64) -> Result<(), i32> {
        let bundle = self.resolve_token_mut(token)?;
        bundle.cancelled = true;
        Ok(())
    }

    pub fn close(&mut self) -> Result<(), i32> {
        if self.lifecycle == Lifecycle::Open {
            self.lifecycle = Lifecycle::Closing;
            self.epoch = self.epoch.saturating_add(1);
        }
        for bundle in self.bundles.values_mut() {
            bundle.cancelled = true;
        }
        if !self.bundles.is_empty() {
            return Err(BUSY);
        }
        self.lifecycle = Lifecycle::Closed;
        Ok(())
    }

    pub fn open(&mut self) -> Result<(), i32> {
        match self.lifecycle {
            Lifecycle::Open => Ok(()),
            Lifecycle::Closing => Err(BUSY),
            Lifecycle::Closed => {
                if !self.bundles.is_empty() {
                    return Err(BUSY);
                }
                self.epoch = self.epoch.saturating_add(1);
                self.lifecycle = Lifecycle::Open;
                Ok(())
            }
        }
    }

    pub fn stats(&self) -> ResourceBundleStatsV1 {
        ResourceBundleStatsV1 {
            abi_version: ABI_VERSION,
            record_size: STATS_SIZE,
            lifecycle: self.lifecycle.code(),
            reserved: 0,
            active_bundles: self.bundles.len() as u64,
            total_bytes: self.total_bytes,
            budget_bytes: self.hard_total_budget,
            next_generation: self.next_generation,
        }
    }
}

static STORE: OnceLock<Mutex<BundleStore>> = OnceLock::new();
thread_local! {
    static ISOLATED_TEST_STORE: RefCell<Option<Arc<Mutex<BundleStore>>>> = const { RefCell::new(None) };
}

fn with_store<T>(body: impl FnOnce(&mut BundleStore) -> Result<T, i32>) -> Result<T, i32> {
    let isolated = ISOLATED_TEST_STORE.with(|slot| slot.borrow().clone());
    if let Some(arc_mutex) = isolated {
        let mut guard = arc_mutex.lock().map_err(|_| POISONED)?;
        return body(&mut guard);
    }
    let mutex = STORE.get_or_init(|| Mutex::new(BundleStore::default()));
    let mut guard = mutex.lock().map_err(|_| POISONED)?;
    body(&mut guard)
}

struct StagingGuard {
    reserved: u64,
    active: bool,
}

impl StagingGuard {
    fn new(reserved: u64) -> Self {
        Self {
            reserved,
            active: true,
        }
    }

    fn release_in_store(&mut self, store: &mut BundleStore) {
        if self.active {
            self.active = false;
            store.release_reservation(self.reserved);
        }
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = with_store(|store| {
                store.release_reservation(self.reserved);
                Ok(())
            });
        }
    }
}

fn resolve_bundle_budget(budget_bytes: u64) -> Result<u64, i32> {
    if budget_bytes == 0 {
        return Ok(DEFAULT_BUNDLE_BUDGET);
    }
    if budget_bytes > DEFAULT_BUNDLE_BUDGET {
        return Err(LIMIT);
    }
    Ok(budget_bytes)
}

fn valid_uuid(id: &[u8; 16]) -> bool {
    *id != [0u8; 16]
}

fn valid_archive_family(family: u32, compressed_length: u64, payload_len: usize) -> bool {
    match family {
        ARCHIVE_LOADED => compressed_length == 0,
        ARCHIVE_V5 | ARCHIVE_V8 | ARCHIVE_V80 => payload_len == 0 || compressed_length > 0,
        _ => false,
    }
}

fn entry_record_size(
    component_name_len: usize,
    filename_len: usize,
    payload_len: usize,
) -> Result<u64, i32> {
    let total = (ENTRY_PREFIX_SIZE as u64)
        .checked_add(component_name_len as u64)
        .and_then(|n| n.checked_add(filename_len as u64))
        .and_then(|n| n.checked_add(payload_len as u64))
        .ok_or(LIMIT)?;
    if total > u32::MAX as u64 {
        return Err(LIMIT);
    }
    Ok(total)
}

fn ref_record_size(slot_name_len: usize, texture_filename_len: usize) -> Result<u64, i32> {
    let total = (REF_PREFIX_SIZE as u64)
        .checked_add(slot_name_len as u64)
        .and_then(|n| n.checked_add(texture_filename_len as u64))
        .ok_or(LIMIT)?;
    if total > u32::MAX as u64 {
        return Err(LIMIT);
    }
    Ok(total)
}

fn validate_and_normalize_bundle(
    entries: &mut [ResourceEntry],
    references: &[ResourceRef],
) -> Result<(), i32> {
    if entries.len() as u64 > MAX_ENTRIES || references.len() as u64 > MAX_REFS {
        return Err(LIMIT);
    }
    let mut seen_ids: HashSet<[u8; 16]> = HashSet::with_capacity(entries.len());
    let mut seen_indices: HashSet<(u32, i32)> = HashSet::with_capacity(entries.len());
    let mut index_by_id: HashMap<[u8; 16], i32> = HashMap::with_capacity(entries.len());

    for entry in entries.iter_mut() {
        if entry.resource_kind != KIND_EMBEDDED_FILE && entry.resource_kind != KIND_IMAGE {
            return Err(UNSUPPORTED);
        }
        if entry.flags & FLAG_HAS_USERDATA != 0 {
            return Err(UNSUPPORTED);
        }
        if entry.flags & FLAG_ERROR_STATE != 0 || entry.flags & !FLAG_NAME_IS_SET != 0 {
            return Err(INVALID);
        }
        if entry.component_name.len() > MAX_NAME_BYTES || entry.filename.len() > MAX_NAME_BYTES {
            return Err(LIMIT);
        }
        if entry.component_name.as_bytes().contains(&0) || entry.filename.as_bytes().contains(&0) {
            return Err(INVALID);
        }
        if entry.flags & FLAG_NAME_IS_SET == 0 && !entry.component_name.is_empty() {
            return Err(INVALID);
        }
        if entry.index < 0 || !valid_uuid(&entry.id) {
            return Err(INVALID);
        }
        if !valid_archive_family(
            entry.archive_family,
            entry.compressed_length,
            entry.payload.len(),
        ) {
            return Err(INVALID);
        }
        if !seen_ids.insert(entry.id) {
            return Err(INVALID);
        }
        if !seen_indices.insert((entry.resource_kind, entry.index)) {
            return Err(INVALID);
        }
        // Always derive SHA-256 from the admitted bytes rather than trusting caller digests.
        entry.payload_sha256 = Sha256::digest(&entry.payload).into();
        index_by_id.insert(entry.id, entry.index);
    }

    for reference in references {
        if !matches!(
            reference.ref_kind,
            REF_MATERIAL_BITMAP | REF_RENDER_CONTENT_TEXTURE | REF_IMAGE_COMPONENT
        ) {
            return Err(UNSUPPORTED);
        }
        if reference.slot_name.len() > MAX_NAME_BYTES
            || reference.texture_filename.len() > MAX_NAME_BYTES
        {
            return Err(LIMIT);
        }
        if reference.slot_name.as_bytes().contains(&0)
            || reference.texture_filename.as_bytes().contains(&0)
        {
            return Err(INVALID);
        }
        if reference.owner_index < 0
            || !valid_uuid(&reference.owner_id)
            || !valid_uuid(&reference.resource_id)
            || reference.resource_index < 0
        {
            return Err(INVALID);
        }
        // Every resource reference must resolve strictly within the bundle; external
        // filesystem paths are never consulted to satisfy a missing resource.
        let target_index = index_by_id.get(&reference.resource_id).ok_or(ABSENT)?;
        if *target_index != reference.resource_index {
            return Err(INVALID);
        }
    }
    Ok(())
}

fn apply_replacements(
    mut entries: Vec<ResourceEntry>,
    mut references: Vec<ResourceRef>,
    replacements: Vec<ResourceEntry>,
) -> Result<(Vec<ResourceEntry>, Vec<ResourceRef>), i32> {
    let mut seen_ids: HashSet<[u8; 16]> = HashSet::with_capacity(replacements.len());
    let mut renamed: HashMap<[u8; 16], String> = HashMap::new();

    for replacement in replacements {
        if replacement.flags & FLAG_HAS_USERDATA != 0 {
            return Err(UNSUPPORTED);
        }
        if replacement.flags & FLAG_ERROR_STATE != 0 || replacement.flags & !FLAG_NAME_IS_SET != 0 {
            return Err(INVALID);
        }
        if replacement.component_name.len() > MAX_NAME_BYTES
            || replacement.filename.len() > MAX_NAME_BYTES
        {
            return Err(LIMIT);
        }
        if replacement.component_name.as_bytes().contains(&0)
            || replacement.filename.as_bytes().contains(&0)
        {
            return Err(INVALID);
        }
        if replacement.flags & FLAG_NAME_IS_SET == 0 && !replacement.component_name.is_empty() {
            return Err(INVALID);
        }
        if replacement.index < 0 || !valid_uuid(&replacement.id) {
            return Err(INVALID);
        }
        if !seen_ids.insert(replacement.id) {
            return Err(INVALID);
        }
        if !valid_archive_family(
            replacement.archive_family,
            replacement.compressed_length,
            replacement.payload.len(),
        ) {
            return Err(INVALID);
        }
        let slot = entries
            .iter_mut()
            .find(|entry| entry.id == replacement.id)
            .ok_or(ABSENT)?;
        if slot.resource_kind != replacement.resource_kind || slot.index != replacement.index {
            return Err(INVALID);
        }
        if slot.filename != replacement.filename {
            renamed.insert(replacement.id, replacement.filename.clone());
        }
        *slot = replacement;
    }

    if !renamed.is_empty() {
        for reference in &mut references {
            if let Some(new_name) = renamed.get(&reference.resource_id) {
                reference.texture_filename = new_name.clone();
            }
        }
    }

    Ok((entries, references))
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

fn read_u32_slice(bytes: &[u8], at: usize) -> Result<u32, i32> {
    let slice = bytes.get(at..at + 4).ok_or(INVALID)?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| INVALID)?;
    Ok(u32::from_le_bytes(arr))
}

fn read_i32_slice(bytes: &[u8], at: usize) -> Result<i32, i32> {
    let slice = bytes.get(at..at + 4).ok_or(INVALID)?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| INVALID)?;
    Ok(i32::from_le_bytes(arr))
}

fn read_u64_slice(bytes: &[u8], at: usize) -> Result<u64, i32> {
    let slice = bytes.get(at..at + 8).ok_or(INVALID)?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| INVALID)?;
    Ok(u64::from_le_bytes(arr))
}

fn decode_serialized_bundle_skipping(
    bytes: &[u8],
    skip_payload_ids: Option<&HashSet<[u8; 16]>>,
) -> Result<(Vec<ResourceEntry>, Vec<ResourceRef>), i32> {
    if bytes.len() < HEADER_SIZE {
        return Err(INVALID);
    }
    if read_u32_slice(bytes, 0)? != ABI_VERSION
        || read_u32_slice(bytes, 4)? != HEADER_SIZE as u32
        || bytes.get(8..16) != Some(MAGIC.as_slice())
    {
        return Err(INVALID);
    }
    let entry_count = usize::try_from(read_u64_slice(bytes, 32)?).map_err(|_| LIMIT)?;
    let ref_count = usize::try_from(read_u64_slice(bytes, 40)?).map_err(|_| LIMIT)?;
    let total_bytes = read_u64_slice(bytes, 56)?;
    if total_bytes != bytes.len() as u64 {
        return Err(INVALID);
    }

    let mut at = HEADER_SIZE;
    let mut entries = Vec::with_capacity(entry_count.min(MAX_ENTRIES as usize));
    for _ in 0..entry_count {
        if bytes.len().saturating_sub(at) < ENTRY_PREFIX_SIZE {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at)? != ABI_VERSION {
            return Err(INVALID);
        }
        let rec_size = read_u32_slice(bytes, at + 4)? as usize;
        if rec_size < ENTRY_PREFIX_SIZE || rec_size > bytes.len().saturating_sub(at) {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at + 8)? != RECORD_ENTRY {
            return Err(INVALID);
        }
        let resource_kind = read_u32_slice(bytes, at + 12)?;
        let flags = read_u32_slice(bytes, at + 16)?;
        let index = read_i32_slice(bytes, at + 20)?;
        let id: [u8; 16] = bytes
            .get(at + 24..at + 40)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?;
        let archive_family = read_u32_slice(bytes, at + 40)?;
        let compressed_length = read_u64_slice(bytes, at + 48)?;
        let comp_len = usize::try_from(read_u64_slice(bytes, at + 56)?).map_err(|_| LIMIT)?;
        let file_len = usize::try_from(read_u64_slice(bytes, at + 64)?).map_err(|_| LIMIT)?;
        let pay_len = usize::try_from(read_u64_slice(bytes, at + 72)?).map_err(|_| LIMIT)?;
        let payload_sha256: [u8; 32] = bytes
            .get(at + 80..at + 112)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?;
        let expected_rec = ENTRY_PREFIX_SIZE
            .checked_add(comp_len)
            .and_then(|n| n.checked_add(file_len))
            .and_then(|n| n.checked_add(pay_len))
            .ok_or(LIMIT)?;
        if expected_rec != rec_size {
            return Err(INVALID);
        }
        let mut cursor = at + ENTRY_PREFIX_SIZE;
        let comp_slice = bytes.get(cursor..cursor + comp_len).ok_or(INVALID)?;
        let component_name = String::from_utf8(comp_slice.to_vec()).map_err(|_| INVALID)?;
        cursor += comp_len;
        let file_slice = bytes.get(cursor..cursor + file_len).ok_or(INVALID)?;
        let filename = String::from_utf8(file_slice.to_vec()).map_err(|_| INVALID)?;
        cursor += file_len;
        let skip = skip_payload_ids.is_some_and(|ids| ids.contains(&id));
        let payload = if skip {
            Vec::new()
        } else {
            bytes.get(cursor..cursor + pay_len).ok_or(INVALID)?.to_vec()
        };
        entries.push(ResourceEntry {
            resource_kind,
            flags,
            index,
            archive_family,
            id,
            compressed_length,
            component_name,
            filename,
            payload,
            payload_sha256,
        });
        at += rec_size;
    }

    let mut refs = Vec::with_capacity(ref_count.min(MAX_REFS as usize));
    for _ in 0..ref_count {
        if bytes.len().saturating_sub(at) < REF_PREFIX_SIZE {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at)? != ABI_VERSION {
            return Err(INVALID);
        }
        let rec_size = read_u32_slice(bytes, at + 4)? as usize;
        if rec_size < REF_PREFIX_SIZE || rec_size > bytes.len().saturating_sub(at) {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at + 8)? != RECORD_REF {
            return Err(INVALID);
        }
        let ref_kind = read_u32_slice(bytes, at + 12)?;
        let owner_index = read_i32_slice(bytes, at + 20)?;
        let owner_id: [u8; 16] = bytes
            .get(at + 24..at + 40)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?;
        let resource_id: [u8; 16] = bytes
            .get(at + 40..at + 56)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?;
        let resource_index = read_i32_slice(bytes, at + 56)?;
        let slot_len = usize::try_from(read_u64_slice(bytes, at + 64)?).map_err(|_| LIMIT)?;
        let tex_len = usize::try_from(read_u64_slice(bytes, at + 72)?).map_err(|_| LIMIT)?;
        let expected_rec = REF_PREFIX_SIZE
            .checked_add(slot_len)
            .and_then(|n| n.checked_add(tex_len))
            .ok_or(LIMIT)?;
        if expected_rec != rec_size {
            return Err(INVALID);
        }
        let mut cursor = at + REF_PREFIX_SIZE;
        let slot_slice = bytes.get(cursor..cursor + slot_len).ok_or(INVALID)?;
        let slot_name = String::from_utf8(slot_slice.to_vec()).map_err(|_| INVALID)?;
        cursor += slot_len;
        let tex_slice = bytes.get(cursor..cursor + tex_len).ok_or(INVALID)?;
        let texture_filename = String::from_utf8(tex_slice.to_vec()).map_err(|_| INVALID)?;
        refs.push(ResourceRef {
            ref_kind,
            owner_index,
            resource_index,
            owner_id,
            resource_id,
            slot_name,
            texture_filename,
        });
        at += rec_size;
    }

    if at != bytes.len() {
        return Err(INVALID);
    }
    Ok((entries, refs))
}

fn serialize_bundle(
    token: u64,
    source_token: u64,
    entries: &[ResourceEntry],
    references: &[ResourceRef],
    bundle_budget: u64,
) -> Result<Vec<u8>, i32> {
    let mut total_payload_bytes: u64 = 0;
    let mut total_bundle_bytes: u64 = HEADER_SIZE as u64;

    for entry in entries {
        let payload_len = entry.payload.len() as u64;
        total_payload_bytes = total_payload_bytes.checked_add(payload_len).ok_or(LIMIT)?;
        let rec_sz = entry_record_size(
            entry.component_name.len(),
            entry.filename.len(),
            entry.payload.len(),
        )?;
        total_bundle_bytes = total_bundle_bytes.checked_add(rec_sz).ok_or(LIMIT)?;
    }

    for reference in references {
        let rec_sz = ref_record_size(reference.slot_name.len(), reference.texture_filename.len())?;
        total_bundle_bytes = total_bundle_bytes.checked_add(rec_sz).ok_or(LIMIT)?;
    }

    if total_bundle_bytes > bundle_budget {
        return Err(LIMIT);
    }
    let capacity = usize::try_from(total_bundle_bytes).map_err(|_| LIMIT)?;
    let mut out = Vec::with_capacity(capacity);

    // Header (64 bytes)
    push_u32(&mut out, ABI_VERSION);
    push_u32(&mut out, HEADER_SIZE as u32);
    out.extend_from_slice(MAGIC);
    push_u64(&mut out, token);
    push_u64(&mut out, source_token);
    push_u64(&mut out, entries.len() as u64);
    push_u64(&mut out, references.len() as u64);
    push_u64(&mut out, total_payload_bytes);
    push_u64(&mut out, total_bundle_bytes);

    for entry in entries {
        let record_size = ENTRY_PREFIX_SIZE
            + entry.component_name.len()
            + entry.filename.len()
            + entry.payload.len();
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, record_size as u32);
        push_u32(&mut out, RECORD_ENTRY);
        push_u32(&mut out, entry.resource_kind);
        push_u32(&mut out, entry.flags);
        push_i32(&mut out, entry.index);
        out.extend_from_slice(&entry.id);
        push_u32(&mut out, entry.archive_family);
        push_u32(&mut out, 0);
        push_u64(&mut out, entry.compressed_length);
        push_u64(&mut out, entry.component_name.len() as u64);
        push_u64(&mut out, entry.filename.len() as u64);
        push_u64(&mut out, entry.payload.len() as u64);
        out.extend_from_slice(&entry.payload_sha256);
        out.extend_from_slice(entry.component_name.as_bytes());
        out.extend_from_slice(entry.filename.as_bytes());
        out.extend_from_slice(&entry.payload);
    }

    for reference in references {
        let record_size =
            REF_PREFIX_SIZE + reference.slot_name.len() + reference.texture_filename.len();
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, record_size as u32);
        push_u32(&mut out, RECORD_REF);
        push_u32(&mut out, reference.ref_kind);
        push_u32(&mut out, 0);
        push_i32(&mut out, reference.owner_index);
        out.extend_from_slice(&reference.owner_id);
        out.extend_from_slice(&reference.resource_id);
        push_i32(&mut out, reference.resource_index);
        push_u32(&mut out, 0);
        push_u64(&mut out, reference.slot_name.len() as u64);
        push_u64(&mut out, reference.texture_filename.len() as u64);
        out.extend_from_slice(reference.slot_name.as_bytes());
        out.extend_from_slice(reference.texture_filename.as_bytes());
    }

    Ok(out)
}

struct SerializedEntryShape {
    resource_kind: u32,
    index: i32,
    record_size: u64,
    filename_start: usize,
    filename_end: usize,
}

struct SerializedBundleShape {
    entries_by_id: HashMap<[u8; 16], SerializedEntryShape>,
    ref_shapes: Vec<([u8; 16], usize)>,
    entries_total_bytes: u64,
    refs_total_bytes: u64,
}

/// Zero-copy structural scan of an admitted `NWRESB01` bundle used during
/// replacement preflight so oversized requests fail without cloning payloads.
fn inspect_serialized_bundle_shape(bytes: &[u8]) -> Result<SerializedBundleShape, i32> {
    if bytes.len() < HEADER_SIZE {
        return Err(INVALID);
    }
    if read_u32_slice(bytes, 0)? != ABI_VERSION
        || read_u32_slice(bytes, 4)? != HEADER_SIZE as u32
        || bytes.get(8..16) != Some(MAGIC.as_slice())
    {
        return Err(INVALID);
    }
    let entry_count = usize::try_from(read_u64_slice(bytes, 32)?).map_err(|_| LIMIT)?;
    let ref_count = usize::try_from(read_u64_slice(bytes, 40)?).map_err(|_| LIMIT)?;
    let total_bytes = read_u64_slice(bytes, 56)?;
    if total_bytes != bytes.len() as u64 {
        return Err(INVALID);
    }

    let mut at = HEADER_SIZE;
    let mut entries_by_id: HashMap<[u8; 16], SerializedEntryShape> =
        HashMap::with_capacity(entry_count.min(MAX_ENTRIES as usize));
    let mut entries_total_bytes: u64 = 0;
    for _ in 0..entry_count {
        if bytes.len().saturating_sub(at) < ENTRY_PREFIX_SIZE {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at)? != ABI_VERSION {
            return Err(INVALID);
        }
        let rec_size = read_u32_slice(bytes, at + 4)? as usize;
        if rec_size < ENTRY_PREFIX_SIZE || rec_size > bytes.len().saturating_sub(at) {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at + 8)? != RECORD_ENTRY {
            return Err(INVALID);
        }
        let resource_kind = read_u32_slice(bytes, at + 12)?;
        let index = read_i32_slice(bytes, at + 20)?;
        let id: [u8; 16] = bytes
            .get(at + 24..at + 40)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?;
        let comp_len = usize::try_from(read_u64_slice(bytes, at + 56)?).map_err(|_| LIMIT)?;
        let file_len = usize::try_from(read_u64_slice(bytes, at + 64)?).map_err(|_| LIMIT)?;
        let pay_len = usize::try_from(read_u64_slice(bytes, at + 72)?).map_err(|_| LIMIT)?;
        let expected_rec = ENTRY_PREFIX_SIZE
            .checked_add(comp_len)
            .and_then(|n| n.checked_add(file_len))
            .and_then(|n| n.checked_add(pay_len))
            .ok_or(LIMIT)?;
        if expected_rec != rec_size {
            return Err(INVALID);
        }
        let filename_start = at + ENTRY_PREFIX_SIZE + comp_len;
        let filename_end = filename_start + file_len;
        entries_total_bytes = entries_total_bytes
            .checked_add(rec_size as u64)
            .ok_or(LIMIT)?;
        entries_by_id.insert(
            id,
            SerializedEntryShape {
                resource_kind,
                index,
                record_size: rec_size as u64,
                filename_start,
                filename_end,
            },
        );
        at += rec_size;
    }

    let mut ref_shapes = Vec::with_capacity(ref_count.min(MAX_REFS as usize));
    let mut refs_total_bytes: u64 = 0;
    for _ in 0..ref_count {
        if bytes.len().saturating_sub(at) < REF_PREFIX_SIZE {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at)? != ABI_VERSION {
            return Err(INVALID);
        }
        let rec_size = read_u32_slice(bytes, at + 4)? as usize;
        if rec_size < REF_PREFIX_SIZE || rec_size > bytes.len().saturating_sub(at) {
            return Err(INVALID);
        }
        if read_u32_slice(bytes, at + 8)? != RECORD_REF {
            return Err(INVALID);
        }
        let resource_id: [u8; 16] = bytes
            .get(at + 40..at + 56)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?;
        let slot_len = usize::try_from(read_u64_slice(bytes, at + 64)?).map_err(|_| LIMIT)?;
        let tex_len = usize::try_from(read_u64_slice(bytes, at + 72)?).map_err(|_| LIMIT)?;
        let expected_rec = REF_PREFIX_SIZE
            .checked_add(slot_len)
            .and_then(|n| n.checked_add(tex_len))
            .ok_or(LIMIT)?;
        if expected_rec != rec_size {
            return Err(INVALID);
        }
        refs_total_bytes = refs_total_bytes.checked_add(rec_size as u64).ok_or(LIMIT)?;
        ref_shapes.push((resource_id, tex_len));
        at += rec_size;
    }

    if at != bytes.len() {
        return Err(INVALID);
    }
    Ok(SerializedBundleShape {
        entries_by_id,
        ref_shapes,
        entries_total_bytes,
        refs_total_bytes,
    })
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

fn checked_array_len<T>(count: u64, declared_bytes: u64, max_count: u64) -> Result<usize, i32> {
    if count > max_count {
        return Err(LIMIT);
    }
    let item_size = std::mem::size_of::<T>() as u64;
    let Some(expected) = count.checked_mul(item_size) else {
        return Err(LIMIT);
    };
    if expected != declared_bytes {
        return Err(INVALID);
    }
    usize::try_from(count).map_err(|_| LIMIT)
}

struct ReplacementShape<'a> {
    id: [u8; 16],
    resource_kind: u32,
    index: i32,
    component_name_len: usize,
    filename_len: usize,
    filename_bytes: &'a [u8],
    payload_len: usize,
}

unsafe fn borrowed_utf8_checked<'a>(ptr: *const u8, len: usize) -> Result<&'a [u8], i32> {
    if len == 0 {
        return Ok(&[]);
    }
    // SAFETY: caller preflight verified non-null, bounded, non-overlapping span.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    if slice.contains(&0) {
        return Err(INVALID);
    }
    let _ = std::str::from_utf8(slice).map_err(|_| INVALID)?;
    Ok(slice)
}

struct EntriesPreflight<'a> {
    total_bytes: u64,
    shapes: Vec<ReplacementShape<'a>>,
    index_by_id: HashMap<[u8; 16], i32>,
}

unsafe fn preflight_entries<'a>(
    ptr: *const ResourceEntryInputV1,
    count: u64,
    byte_len: u64,
    out_addr: usize,
    out_len: usize,
) -> Result<EntriesPreflight<'a>, i32> {
    let count = checked_array_len::<ResourceEntryInputV1>(count, byte_len, MAX_ENTRIES)?;
    if !span_is_valid(ptr, count) {
        return Err(INVALID);
    }
    let byte_len_usize = usize::try_from(byte_len).map_err(|_| LIMIT)?;
    if ranges_overlap(out_addr, out_len, ptr as usize, byte_len_usize) {
        return Err(INVALID);
    }
    let mut total_bytes: u64 = 0;
    let mut shapes = Vec::with_capacity(count);
    let mut seen_ids: HashSet<[u8; 16]> = HashSet::with_capacity(count);
    let mut seen_indices: HashSet<(u32, i32)> = HashSet::with_capacity(count);
    let mut index_by_id: HashMap<[u8; 16], i32> = HashMap::with_capacity(count);

    for idx in 0..count {
        // SAFETY: `span_is_valid` checked alignment and `count * size` bounds.
        let raw_ptr = unsafe { ptr.add(idx) };
        // SAFETY: non-null, aligned, and readable.
        let (abi, rec_size) = unsafe {
            (
                std::ptr::read_unaligned(raw_ptr.cast::<u32>()),
                std::ptr::read_unaligned(raw_ptr.cast::<u32>().add(1)),
            )
        };
        if abi != ABI_VERSION || rec_size != ENTRY_INPUT_SIZE {
            return Err(INVALID);
        }
        // SAFETY: `abi_version` and `record_size` match `ResourceEntryInputV1`.
        let item = unsafe { std::ptr::read(raw_ptr) };
        if item.flags & FLAG_HAS_USERDATA != 0 {
            return Err(UNSUPPORTED);
        }
        if item.flags & FLAG_ERROR_STATE != 0 || item.flags & !FLAG_NAME_IS_SET != 0 {
            return Err(INVALID);
        }
        if item.resource_kind != KIND_EMBEDDED_FILE && item.resource_kind != KIND_IMAGE {
            return Err(UNSUPPORTED);
        }
        if item.index < 0 || !valid_uuid(&item.id) {
            return Err(INVALID);
        }
        if !seen_ids.insert(item.id) || !seen_indices.insert((item.resource_kind, item.index)) {
            return Err(INVALID);
        }
        index_by_id.insert(item.id, item.index);

        let comp_len = usize::try_from(item.component_name_len).map_err(|_| LIMIT)?;
        let file_len = usize::try_from(item.filename_len).map_err(|_| LIMIT)?;
        let pay_len = usize::try_from(item.payload_len).map_err(|_| LIMIT)?;
        if comp_len > MAX_NAME_BYTES || file_len > MAX_NAME_BYTES {
            return Err(LIMIT);
        }
        if item.flags & FLAG_NAME_IS_SET == 0 && comp_len != 0 {
            return Err(INVALID);
        }
        if !valid_archive_family(item.archive_family, item.compressed_length, pay_len) {
            return Err(INVALID);
        }
        if !span_is_valid(item.component_name, comp_len)
            || !span_is_valid(item.filename, file_len)
            || !span_is_valid(item.payload, pay_len)
        {
            return Err(INVALID);
        }
        if ranges_overlap(out_addr, out_len, item.component_name as usize, comp_len)
            || ranges_overlap(out_addr, out_len, item.filename as usize, file_len)
            || ranges_overlap(out_addr, out_len, item.payload as usize, pay_len)
        {
            return Err(INVALID);
        }
        // Validate UTF-8 on borrowed slices before any payload allocation/hashing.
        // SAFETY: validated span & non-overlap above.
        let _ = unsafe { borrowed_utf8_checked(item.component_name, comp_len)? };
        // SAFETY: validated span & non-overlap above.
        let filename_bytes = unsafe { borrowed_utf8_checked(item.filename, file_len)? };
        let rec_bytes = entry_record_size(comp_len, file_len, pay_len)?;
        total_bytes = total_bytes.checked_add(rec_bytes).ok_or(LIMIT)?;
        shapes.push(ReplacementShape {
            id: item.id,
            resource_kind: item.resource_kind,
            index: item.index,
            component_name_len: comp_len,
            filename_len: file_len,
            filename_bytes,
            payload_len: pay_len,
        });
    }
    Ok(EntriesPreflight {
        total_bytes,
        shapes,
        index_by_id,
    })
}

unsafe fn preflight_references(
    ptr: *const ResourceRefInputV1,
    count: u64,
    byte_len: u64,
    index_by_id: &HashMap<[u8; 16], i32>,
    out_addr: usize,
    out_len: usize,
) -> Result<u64, i32> {
    let count = checked_array_len::<ResourceRefInputV1>(count, byte_len, MAX_REFS)?;
    if !span_is_valid(ptr, count) {
        return Err(INVALID);
    }
    let byte_len_usize = usize::try_from(byte_len).map_err(|_| LIMIT)?;
    if ranges_overlap(out_addr, out_len, ptr as usize, byte_len_usize) {
        return Err(INVALID);
    }
    let mut total_bytes: u64 = 0;
    for idx in 0..count {
        // SAFETY: `span_is_valid` checked alignment and `count * size` bounds.
        let raw_ptr = unsafe { ptr.add(idx) };
        // SAFETY: non-null, aligned, and readable.
        let (abi, rec_size) = unsafe {
            (
                std::ptr::read_unaligned(raw_ptr.cast::<u32>()),
                std::ptr::read_unaligned(raw_ptr.cast::<u32>().add(1)),
            )
        };
        if abi != ABI_VERSION || rec_size != REF_INPUT_SIZE {
            return Err(INVALID);
        }
        // SAFETY: `abi_version` and `record_size` match `ResourceRefInputV1`.
        let item = unsafe { std::ptr::read(raw_ptr) };
        if item.flags != 0 {
            return Err(INVALID);
        }
        if !matches!(
            item.ref_kind,
            REF_MATERIAL_BITMAP | REF_RENDER_CONTENT_TEXTURE | REF_IMAGE_COMPONENT
        ) {
            return Err(UNSUPPORTED);
        }
        if item.owner_index < 0
            || item.resource_index < 0
            || !valid_uuid(&item.owner_id)
            || !valid_uuid(&item.resource_id)
        {
            return Err(INVALID);
        }
        let target_index = index_by_id.get(&item.resource_id).ok_or(ABSENT)?;
        if *target_index != item.resource_index {
            return Err(INVALID);
        }
        let slot_len = usize::try_from(item.slot_name_len).map_err(|_| LIMIT)?;
        let tex_len = usize::try_from(item.texture_filename_len).map_err(|_| LIMIT)?;
        if slot_len > MAX_NAME_BYTES || tex_len > MAX_NAME_BYTES {
            return Err(LIMIT);
        }
        if !span_is_valid(item.slot_name, slot_len)
            || !span_is_valid(item.texture_filename, tex_len)
        {
            return Err(INVALID);
        }
        if ranges_overlap(out_addr, out_len, item.slot_name as usize, slot_len)
            || ranges_overlap(out_addr, out_len, item.texture_filename as usize, tex_len)
        {
            return Err(INVALID);
        }
        // Validate UTF-8 on borrowed slices before any payload allocation/hashing.
        // SAFETY: validated span & non-overlap above.
        let _ = unsafe { borrowed_utf8_checked(item.slot_name, slot_len)? };
        // SAFETY: validated span & non-overlap above.
        let _ = unsafe { borrowed_utf8_checked(item.texture_filename, tex_len)? };
        let rec_bytes = ref_record_size(slot_len, tex_len)?;
        total_bytes = total_bytes.checked_add(rec_bytes).ok_or(LIMIT)?;
    }
    Ok(total_bytes)
}

unsafe fn copy_bytes_checked(ptr: *const u8, len: u64) -> Result<Vec<u8>, i32> {
    let len = usize::try_from(len).map_err(|_| LIMIT)?;
    if len == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: preflight already verified non-null, non-overlapping, bounded span.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    Ok(slice.to_vec())
}

unsafe fn copy_utf8_checked(ptr: *const u8, len: u64) -> Result<String, i32> {
    // SAFETY: delegates to `copy_bytes_checked` with preflighted span contract.
    let bytes = unsafe { copy_bytes_checked(ptr, len)? };
    String::from_utf8(bytes).map_err(|_| INVALID)
}

unsafe fn read_entries(
    ptr: *const ResourceEntryInputV1,
    count: u64,
) -> Result<Vec<ResourceEntry>, i32> {
    let count = usize::try_from(count).map_err(|_| LIMIT)?;
    let mut entries = Vec::with_capacity(count);
    for idx in 0..count {
        // SAFETY: preflight verified array alignment and length.
        let item = unsafe { std::ptr::read(ptr.add(idx)) };
        // SAFETY: preflight verified component_name, filename, and payload spans.
        let component_name =
            unsafe { copy_utf8_checked(item.component_name, item.component_name_len)? };
        // SAFETY: preflight verified span.
        let filename = unsafe { copy_utf8_checked(item.filename, item.filename_len)? };
        // SAFETY: preflight verified span and aggregate budget.
        let payload = unsafe { copy_bytes_checked(item.payload, item.payload_len)? };
        let payload_sha256: [u8; 32] = Sha256::digest(&payload).into();
        entries.push(ResourceEntry {
            resource_kind: item.resource_kind,
            flags: item.flags,
            index: item.index,
            archive_family: item.archive_family,
            id: item.id,
            compressed_length: item.compressed_length,
            component_name,
            filename,
            payload,
            payload_sha256,
        });
    }
    Ok(entries)
}

unsafe fn read_references(
    ptr: *const ResourceRefInputV1,
    count: u64,
) -> Result<Vec<ResourceRef>, i32> {
    let count = usize::try_from(count).map_err(|_| LIMIT)?;
    let mut references = Vec::with_capacity(count);
    for idx in 0..count {
        // SAFETY: preflight verified array alignment and length.
        let item = unsafe { std::ptr::read(ptr.add(idx)) };
        // SAFETY: preflight verified slot_name and texture_filename spans.
        let slot_name = unsafe { copy_utf8_checked(item.slot_name, item.slot_name_len)? };
        // SAFETY: preflight verified span.
        let texture_filename =
            unsafe { copy_utf8_checked(item.texture_filename, item.texture_filename_len)? };
        references.push(ResourceRef {
            ref_kind: item.ref_kind,
            owner_index: item.owner_index,
            resource_index: item.resource_index,
            owner_id: item.owner_id,
            resource_id: item.resource_id,
            slot_name,
            texture_filename,
        });
    }
    Ok(references)
}

#[no_mangle]
pub extern "C" fn narwhal_resource_bundle_abi_v1() -> u32 {
    ABI_VERSION
}

unsafe fn extract_with_expected_epoch(
    request: *const ResourceBundleExtractV1,
    token: *mut u64,
    expected_epoch: Option<u64>,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<ResourceBundleExtractV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    let req_addr = request as usize;
    let token_addr = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(token_addr, token_len, req_addr, EXTRACT_SIZE as usize) {
        return INVALID;
    }
    // SAFETY: `request` is non-null; `read_unaligned` inspects ABI header first.
    let (abi, rec_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || rec_size != EXTRACT_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and validated header matches struct layout.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 || req.reserved != 0 {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<u64, i32> {
        let budget = resolve_bundle_budget(req.budget_bytes)?;
        // SAFETY: preflight validates all spans, aliasing, UTF-8, reference resolution,
        // and aggregate sizes before reserving staging budget or copying payloads.
        let entries_pf = unsafe {
            preflight_entries(
                req.entries,
                req.entry_count,
                req.entries_byte_len,
                token_addr,
                token_len,
            )?
        };
        // SAFETY: preflight validates reference array, nested spans, UTF-8, and ID resolution.
        let ref_bytes = unsafe {
            preflight_references(
                req.references,
                req.reference_count,
                req.references_byte_len,
                &entries_pf.index_by_id,
                token_addr,
                token_len,
            )?
        };
        let aggregate = (HEADER_SIZE as u64)
            .checked_add(entries_pf.total_bytes)
            .and_then(|n| n.checked_add(ref_bytes))
            .ok_or(LIMIT)?;
        if aggregate > budget {
            return Err(LIMIT);
        }
        let epoch = with_store(|store| store.reserve_staging(expected_epoch, aggregate))?;
        let mut guard = StagingGuard::new(aggregate);
        // SAFETY: preflight verified spans and aggregate budget.
        let entries = unsafe { read_entries(req.entries, req.entry_count)? };
        // SAFETY: preflight verified spans.
        let references = unsafe { read_references(req.references, req.reference_count)? };
        with_store(|store| {
            guard.release_in_store(store);
            store.extract_at_epoch(entries, references, req.budget_bytes, epoch)
        })
    })) {
        Ok(Ok(issued)) => {
            // SAFETY: `token` is aligned, writable, and non-overlapping.
            unsafe { *token = issued };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Extract and admit an exact embedded-file/image resource bundle with bounded
/// ownership. Preflights aggregate byte budgets before copying or hashing
/// payloads. On success writes a nonzero generation-tagged token to `*token`.
/// On any failure `*token` is untouched and no partial bundle is retained.
///
/// # Safety
/// `request` addresses one aligned `ResourceBundleExtractV1`; `token` addresses
/// one aligned writable `u64` that does not overlap `request` or any borrowed
/// input span. All input pointers are borrowed for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn narwhal_resource_bundle_extract_v1(
    request: *const ResourceBundleExtractV1,
    token: *mut u64,
) -> i32 {
    // SAFETY: forwards caller contract directly to `extract_with_expected_epoch`.
    unsafe { extract_with_expected_epoch(request, token, None) }
}

/// Internal SDK coordination hook: capture store lifecycle epoch and available
/// staging budget before parsing an archive in C++.
///
/// # Safety
/// `epoch_out` and `available_out` are aligned writable `u64` pointers.
#[no_mangle]
pub unsafe extern "C" fn narwhal_resource_bundle_sdk_begin_extract_v1(
    budget_bytes: u64,
    epoch_out: *mut u64,
    available_out: *mut u64,
) -> i32 {
    if epoch_out.is_null()
        || available_out.is_null()
        || !(epoch_out as usize).is_multiple_of(std::mem::align_of::<u64>())
        || !(available_out as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| {
        let budget = resolve_bundle_budget(budget_bytes)?;
        let (epoch, store_available) = with_store(|store| store.current_open_epoch())?;
        Ok((epoch, budget.min(store_available)))
    })) {
        Ok(Ok((epoch, available))) => {
            // SAFETY: non-null aligned output pointers.
            unsafe {
                *epoch_out = epoch;
                *available_out = available;
            }
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Internal SDK coordination hook: commit extracted bundle only if the store
/// remained in the exact `expected_epoch` captured before C++ model parsing.
///
/// # Safety
/// Same caller contract as `narwhal_resource_bundle_extract_v1`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_resource_bundle_sdk_commit_extract_v1(
    expected_epoch: u64,
    request: *const ResourceBundleExtractV1,
    token: *mut u64,
) -> i32 {
    // SAFETY: forwards caller contract with explicit `expected_epoch`.
    unsafe { extract_with_expected_epoch(request, token, Some(expected_epoch)) }
}

/// Internal isolation helper so `narwhal_resource_sdk_self_test_v1` exercises
/// close-and-drain on a private thread-local store without cancelling live caller
/// bundles in the global store.
#[no_mangle]
pub extern "C" fn narwhal_resource_bundle_test_store_enter_v1() {
    ISOLATED_TEST_STORE.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(Mutex::new(BundleStore::default())));
    });
}

#[no_mangle]
pub extern "C" fn narwhal_resource_bundle_test_store_exit_v1() {
    ISOLATED_TEST_STORE.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

/// Create a private replacement bundle derived from live `source_token`.
/// Preflights merged aggregate byte budgets before copying or hashing payloads.
/// `source_token` remains immutable until released. On failure `*token` is
/// untouched and no partial bundle is created.
///
/// # Safety
/// `request` addresses one aligned `ResourceBundleReplaceV1`; `token` addresses
/// one aligned writable `u64` that does not overlap `request` or any borrowed
/// input span.
#[no_mangle]
pub unsafe extern "C" fn narwhal_resource_bundle_replace_v1(
    request: *const ResourceBundleReplaceV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<ResourceBundleReplaceV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    let req_addr = request as usize;
    let token_addr = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(token_addr, token_len, req_addr, REPLACE_SIZE as usize) {
        return INVALID;
    }
    // SAFETY: `request` is non-null; `read_unaligned` inspects ABI header first.
    let (abi, rec_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || rec_size != REPLACE_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and validated header matches struct layout.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 || req.reserved != 0 || req.source_token == 0 {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<u64, i32> {
        let budget = resolve_bundle_budget(req.budget_bytes)?;
        // SAFETY: preflight validates replacement spans, UTF-8, and sizes before copy/hash.
        let rep_pf = unsafe {
            preflight_entries(
                req.replacements,
                req.replacement_count,
                req.replacements_byte_len,
                token_addr,
                token_len,
            )?
        };
        let (epoch, reserved) = with_store(|store| {
            store.preflight_and_reserve_replace(req.source_token, &rep_pf.shapes, budget)
        })?;
        let mut guard = StagingGuard::new(reserved);
        // SAFETY: preflight verified spans and merged aggregate budget.
        let replacements = unsafe { read_entries(req.replacements, req.replacement_count)? };
        with_store(|store| {
            guard.release_in_store(store);
            store.replace_at_epoch(req.source_token, replacements, req.budget_bytes, epoch)
        })
    })) {
        Ok(Ok(issued)) => {
            // SAFETY: `token` is aligned, writable, and non-overlapping.
            unsafe { *token = issued };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the immutable `NWRESB01` serialized bytes of `token`.
/// Returns the required byte length (`>= 0`). Copies into `output` ONLY when
/// `required <= capacity`; insufficient capacity (including `output == NULL`,
/// `capacity == 0` length query) leaves `output` byte-for-byte untouched.
/// Errors return negated status codes (`-(status)`).
///
/// # Safety
/// `output` addresses `capacity` writable bytes (or is null when `capacity == 0`).
#[no_mangle]
pub unsafe extern "C" fn narwhal_resource_bundle_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(INVALID as i64);
    }
    if !span_is_valid(output, capacity) {
        return -(INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<usize, i32> {
        let ticket = with_store(|store| store.acquire_read(token))?;
        let len = ticket.bytes().len();
        if len <= capacity && len > 0 {
            // SAFETY: `span_is_valid` verified `output` for `capacity >= len` bytes;
            // `ticket.bytes()` is an immutable Rust-owned `Arc<[u8]>` outside caller memory.
            unsafe {
                std::ptr::copy_nonoverlapping(ticket.bytes().as_ptr(), output, len);
            }
        }
        Ok(len)
    }));
    match result {
        Ok(Ok(len)) => len as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Release `token` and free its owned bytes via the single documented route.
/// Returns `BUSY` without freeing if an active reader holds the bundle.
/// Released tokens become permanently `STALE`.
#[no_mangle]
pub extern "C" fn narwhal_resource_bundle_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        with_store(|store| store.release(token))
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Mark a live bundle `token` cancelled so subsequent `read_v1` calls refuse
/// with `-CANCELLED`. `release_v1` still drains and frees it.
#[no_mangle]
pub extern "C" fn narwhal_resource_bundle_cancel_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| with_store(|store| store.cancel(token)))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Close and drain the bundle store: transitions to `CLOSING` (rejecting new
/// acquisitions with `CLOSED`), cancels live pending work, advances the epoch,
/// and returns `BUSY` without freeing if any leased tokens or active readers
/// remain. Retrying after all leases are released via `release_v1` transitions
/// to `CLOSED` (`OK`).
#[no_mangle]
pub extern "C" fn narwhal_resource_bundle_close_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| with_store(|store| store.close()))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Transition a drained `CLOSED` store back to `OPEN` without resetting the
/// monotonic generation counter. Returns `BUSY` if active leases remain.
#[no_mangle]
pub extern "C" fn narwhal_resource_bundle_open_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| with_store(|store| store.open()))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Query current store lifecycle and memory accounting.
///
/// # Safety
/// `stats` addresses one aligned, writable `ResourceBundleStatsV1` initialized
/// with `abi_version == 1` and `record_size == sizeof(ResourceBundleStatsV1)`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_resource_bundle_stats_v1(
    stats: *mut ResourceBundleStatsV1,
) -> i32 {
    if stats.is_null()
        || !(stats as usize).is_multiple_of(std::mem::align_of::<ResourceBundleStatsV1>())
    {
        return INVALID;
    }
    // SAFETY: `stats` is non-null; `read_unaligned` inspects ABI header first.
    let (abi, rec_size) = unsafe {
        (
            std::ptr::read_unaligned(stats.cast::<u32>()),
            std::ptr::read_unaligned(stats.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || rec_size != STATS_SIZE {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| with_store(|store| Ok(store.stats())))) {
        Ok(Ok(snapshot)) => {
            // SAFETY: `stats` is non-null, aligned, and verified to have `STATS_SIZE`.
            unsafe { std::ptr::write(stats, snapshot) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}
