// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 tables: exact material archives and transactional reference-safe replacement (#668).
//!
//! OURS admission, serialization, and close-and-drain lifetime policy:
//! * Preserves exact logical material table slots (including index gaps), 16-byte UUIDs,
//!   UTF-8 names, and opaque exact `ON_Material` archives (textures, diffuse color, userdata)
//!   without ever silently renumbering slots.
//! * Validates reference safety transactionally before publishing a replacement: any
//!   layer `RenderMaterialIndex >= 0` or object `MaterialIndex >= 0` whose target slot is
//!   absent from the replacement material table is refused (`DANGLING_REF`) with zero
//!   replacement output and source state untouched.
//! * Owns generation-tagged `u64` tokens with explicit reader/replacement leases and a single
//!   close-and-drain release route (`narwhal_material_archive_release_v1`): closing rejects
//!   new acquisitions (`CANCELLED`), cancels pending work, and returns `BUSY` without freeing
//!   while any lease remains active.

use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    mem::{align_of, size_of},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const GENERATION_MISMATCH: i32 = 2;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 5;
pub const CORRUPT: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const STALE: i32 = 14;
pub const BUSY: i32 = 15;
pub const DANGLING_REF: i32 = 16;
pub const CANCELLED: i32 = 17;

pub const MATERIAL_SOURCE_FROM_LAYER: u32 = 0;
pub const MATERIAL_SOURCE_FROM_OBJECT: u32 = 1;
pub const MATERIAL_SOURCE_FROM_PARENT: u32 = 2;
pub const UNSET_INDEX: i32 = -1;

pub const FLAG_INHERIT_SOURCE_REFS: u32 = 1;

pub const STREAM_KIND_SNAPSHOT: u32 = 1;
pub const STREAM_KIND_REPLACEMENT: u32 = 2;

pub const RECORD_KIND_MATERIAL: u32 = 1;
pub const RECORD_KIND_LAYER_REF: u32 = 2;
pub const RECORD_KIND_OBJECT_REF: u32 = 3;

pub const STREAM_HEADER_SIZE: usize = 64;
pub const MATERIAL_RECORD_PREFIX_SIZE: usize = 80;
pub const LAYER_REF_RECORD_SIZE: usize = 40;
pub const OBJECT_REF_RECORD_SIZE: usize = 48;

// OURS: conservative admission bounds for this table archive API.
pub const MAX_ARCHIVES: usize = 4096;
pub const MAX_MANIFEST_LIMIT: u32 = 1_000_000;
pub const MAX_MATERIALS: usize = 100_000;
pub const MAX_LAYER_REFS: usize = 200_000;
pub const MAX_OBJECT_REFS: usize = 1_000_000;
pub const MAX_NAME_BYTES: usize = 64 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_STREAM_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_OUTPUT_CAPACITY: usize = 512 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MaterialArchiveEntryV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub slot_index: i32,
    pub flags: u32,
    pub material_id: [u8; 16],
    pub name: *const u8,
    pub name_len: u64,
    pub archive: *const u8,
    pub archive_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MaterialLayerRefV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub layer_index: i32,
    pub material_index: i32,
    pub layer_id: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MaterialObjectRefV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub layer_index: i32,
    pub material_index: i32,
    pub material_source: u32,
    pub flags: u32,
    pub object_id: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MaterialArchiveSnapshotRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub manifest_limit: u32,
    pub flags: u32,
    pub generation: u64,
    pub materials: *const MaterialArchiveEntryV1,
    pub material_count: u64,
    pub layer_refs: *const MaterialLayerRefV1,
    pub layer_ref_count: u64,
    pub object_refs: *const MaterialObjectRefV1,
    pub object_ref_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MaterialArchiveReplaceRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub target_manifest_limit: u32,
    pub flags: u32,
    pub source_token: u64,
    pub expected_source_generation: u64,
    pub materials: *const MaterialArchiveEntryV1,
    pub material_count: u64,
    pub layer_refs: *const MaterialLayerRefV1,
    pub layer_ref_count: u64,
    pub object_refs: *const MaterialObjectRefV1,
    pub object_ref_count: u64,
}

const ENTRY_V1_SIZE: u32 = size_of::<MaterialArchiveEntryV1>() as u32;
const LAYER_REF_V1_SIZE: u32 = size_of::<MaterialLayerRefV1>() as u32;
const OBJECT_REF_V1_SIZE: u32 = size_of::<MaterialObjectRefV1>() as u32;
const SNAPSHOT_REQ_V1_SIZE: u32 = size_of::<MaterialArchiveSnapshotRequestV1>() as u32;
const REPLACE_REQ_V1_SIZE: u32 = size_of::<MaterialArchiveReplaceRequestV1>() as u32;

/// Safe Rust representation of one material table entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaterialRecord {
    pub slot_index: i32,
    pub material_id: [u8; 16],
    pub name: String,
    pub archive: Vec<u8>,
}

/// Safe Rust representation of one layer material reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerMaterialRef {
    pub layer_index: i32,
    pub material_index: i32,
    pub layer_id: [u8; 16],
}

/// Safe Rust representation of one object material reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectMaterialRef {
    pub layer_index: i32,
    pub material_index: i32,
    pub material_source: u32,
    pub object_id: [u8; 16],
}

#[derive(Clone)]
struct OwnedMaterial {
    slot_index: i32,
    material_id: [u8; 16],
    name: String,
    archive: Vec<u8>,
    archive_sha256: [u8; 32],
}

struct ArchiveSlot {
    slot_gen: u64,
    entry: Option<ArchiveEntry>,
}

struct ArchiveEntry {
    generation: u64,
    layer_refs: Arc<[LayerMaterialRef]>,
    object_refs: Arc<[ObjectMaterialRef]>,
    bytes: Arc<Vec<u8>>,
    active_leases: usize,
    closing: bool,
    cancelled: bool,
}

struct ArchiveStore {
    slots: Vec<ArchiveSlot>,
    next_generation: u64,
}

impl ArchiveStore {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            next_generation: 1,
        }
    }

    fn decode_token(token: u64) -> Option<(usize, u64)> {
        if token == 0 {
            return None;
        }
        let low = (token & 0xFFFF) as usize;
        let slot_idx = low.checked_sub(1)?;
        let slot_gen = token >> 16;
        if slot_gen == 0 {
            return None;
        }
        Some((slot_idx, slot_gen))
    }

    fn slot_mut(&mut self, token: u64) -> Result<&mut ArchiveEntry, i32> {
        let Some((idx, slot_gen)) = Self::decode_token(token) else {
            return Err(ABSENT);
        };
        let Some(slot) = self.slots.get_mut(idx) else {
            return Err(ABSENT);
        };
        if slot.slot_gen != slot_gen {
            return Err(ABSENT);
        }
        slot.entry.as_mut().ok_or(ABSENT)
    }

    fn allocate_slot(&mut self) -> Result<(usize, u64, u64), i32> {
        if let Some((idx, slot)) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, s)| s.entry.is_none())
        {
            slot.slot_gen = if slot.slot_gen >= 0xFFFF_FFFF_FFFF {
                1
            } else {
                slot.slot_gen + 1
            };
            let token = (slot.slot_gen << 16) | ((idx as u64) + 1);
            return Ok((idx, slot.slot_gen, token));
        }
        if self.slots.len() >= MAX_ARCHIVES {
            return Err(LIMIT);
        }
        let idx = self.slots.len();
        let slot_gen = 1u64;
        self.slots.push(ArchiveSlot {
            slot_gen,
            entry: None,
        });
        let token = (slot_gen << 16) | ((idx as u64) + 1);
        Ok((idx, slot_gen, token))
    }
}

static STORE: OnceLock<Mutex<ArchiveStore>> = OnceLock::new();

fn store() -> Result<std::sync::MutexGuard<'static, ArchiveStore>, i32> {
    STORE
        .get_or_init(|| Mutex::new(ArchiveStore::new()))
        .lock()
        .map_err(|_| POISONED)
}

/// Safe RAII reader/consumer lease on a live material archive token.
/// While held, `narwhal_material_archive_release_v1` returns `BUSY` without freeing.
pub struct MaterialArchiveLease {
    token: u64,
    generation: u64,
    layer_refs: Arc<[LayerMaterialRef]>,
    object_refs: Arc<[ObjectMaterialRef]>,
    bytes: Arc<Vec<u8>>,
}

impl MaterialArchiveLease {
    /// Acquire a reader lease for `token`. Fails with `ABSENT` or `CANCELLED`.
    pub fn acquire(token: u64) -> Result<Self, i32> {
        let mut guard = store()?;
        let entry = guard.slot_mut(token)?;
        if entry.closing || entry.cancelled {
            return Err(CANCELLED);
        }
        entry.active_leases = entry.active_leases.checked_add(1).ok_or(LIMIT)?;
        Ok(Self {
            token,
            generation: entry.generation,
            layer_refs: Arc::clone(&entry.layer_refs),
            object_refs: Arc::clone(&entry.object_refs),
            bytes: Arc::clone(&entry.bytes),
        })
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn is_cancelled(&self) -> Result<bool, i32> {
        let mut guard = store()?;
        let entry = guard.slot_mut(self.token)?;
        Ok(entry.cancelled || entry.closing)
    }
}

impl Drop for MaterialArchiveLease {
    fn drop(&mut self) {
        let cell = STORE.get_or_init(|| Mutex::new(ArchiveStore::new()));
        let mut guard = match cell.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Ok(entry) = guard.slot_mut(self.token) {
            entry.active_leases = entry.active_leases.saturating_sub(1);
        }
    }
}

fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(align_of::<T>())
}

fn span_is_valid<T>(ptr: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if ptr.is_null() || !is_aligned(ptr) {
        return false;
    }
    let Some(bytes) = count.checked_mul(size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn ranges_overlap(a_addr: usize, a_len: usize, b_addr: usize, b_len: usize) -> bool {
    a_len != 0
        && b_len != 0
        && a_addr < b_addr.saturating_add(b_len)
        && b_addr < a_addr.saturating_add(a_len)
}

fn read_borrowed_bytes<'a>(ptr: *const u8, len: u64, max_len: usize) -> Result<&'a [u8], i32> {
    let len_usize = usize::try_from(len).map_err(|_| LIMIT)?;
    if len_usize > max_len {
        return Err(LIMIT);
    }
    if len_usize == 0 {
        return Ok(&[]);
    }
    if !span_is_valid(ptr, len_usize) {
        return Err(INVALID);
    }
    // SAFETY: `span_is_valid` verified non-null, byte alignment, non-overflow, and <= isize::MAX.
    Ok(unsafe { std::slice::from_raw_parts(ptr, len_usize) })
}

fn read_borrowed_slice<'a, T>(ptr: *const T, count: u64, max_count: usize) -> Result<&'a [T], i32> {
    let count_usize = usize::try_from(count).map_err(|_| LIMIT)?;
    if count_usize > max_count {
        return Err(LIMIT);
    }
    if count_usize == 0 {
        return Ok(&[]);
    }
    if !span_is_valid(ptr, count_usize) {
        return Err(INVALID);
    }
    // SAFETY: `span_is_valid` verified non-null, T alignment, non-overflow, and <= isize::MAX.
    Ok(unsafe { std::slice::from_raw_parts(ptr, count_usize) })
}

fn checked_stream_total(
    mat_count: usize,
    layer_count: usize,
    obj_count: usize,
    mat_sizes: impl Iterator<Item = Result<(usize, usize), i32>>,
) -> Result<usize, i32> {
    if mat_count > MAX_MATERIALS || layer_count > MAX_LAYER_REFS || obj_count > MAX_OBJECT_REFS {
        return Err(LIMIT);
    }
    let mut total: usize = STREAM_HEADER_SIZE;
    for item in mat_sizes {
        let (name_len, archive_len) = item?;
        if name_len > MAX_NAME_BYTES {
            return Err(LIMIT);
        }
        if archive_len == 0 {
            return Err(INVALID);
        }
        if archive_len > MAX_ARCHIVE_BYTES {
            return Err(LIMIT);
        }
        let rec_len = MATERIAL_RECORD_PREFIX_SIZE
            .checked_add(name_len)
            .and_then(|n| n.checked_add(archive_len))
            .ok_or(LIMIT)?;
        if u32::try_from(rec_len).is_err() {
            return Err(LIMIT);
        }
        total = total.checked_add(rec_len).ok_or(LIMIT)?;
    }
    let layer_bytes = layer_count
        .checked_mul(LAYER_REF_RECORD_SIZE)
        .ok_or(LIMIT)?;
    let obj_bytes = obj_count.checked_mul(OBJECT_REF_RECORD_SIZE).ok_or(LIMIT)?;
    total = total
        .checked_add(layer_bytes)
        .and_then(|n| n.checked_add(obj_bytes))
        .ok_or(LIMIT)?;
    if total > MAX_STREAM_BYTES {
        return Err(LIMIT);
    }
    Ok(total)
}

fn copy_materials_from_ffi(
    entries: &[MaterialArchiveEntryV1],
    layer_count: usize,
    obj_count: usize,
    token_addr: usize,
) -> Result<Vec<MaterialRecord>, i32> {
    let token_len = size_of::<u64>();
    // Pre-validate headers, spans, aliasing, and total stream byte budget BEFORE copying payloads.
    let _ = checked_stream_total(
        entries.len(),
        layer_count,
        obj_count,
        entries.iter().map(|entry| {
            if entry.abi_version != ABI_VERSION
                || entry.record_size != ENTRY_V1_SIZE
                || entry.flags != 0
            {
                return Err(INVALID);
            }
            let name_len = usize::try_from(entry.name_len).map_err(|_| LIMIT)?;
            let archive_len = usize::try_from(entry.archive_len).map_err(|_| LIMIT)?;
            Ok((name_len, archive_len))
        }),
    )?;

    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let name_bytes = read_borrowed_bytes(entry.name, entry.name_len, MAX_NAME_BYTES)?;
        if ranges_overlap(token_addr, token_len, entry.name as usize, name_bytes.len()) {
            return Err(INVALID);
        }
        let name_str = std::str::from_utf8(name_bytes).map_err(|_| INVALID)?;
        if name_str.as_bytes().contains(&0) {
            return Err(INVALID);
        }
        let archive_bytes =
            read_borrowed_bytes(entry.archive, entry.archive_len, MAX_ARCHIVE_BYTES)?;
        if archive_bytes.is_empty() {
            return Err(INVALID);
        }
        if ranges_overlap(
            token_addr,
            token_len,
            entry.archive as usize,
            archive_bytes.len(),
        ) {
            return Err(INVALID);
        }
        out.push(MaterialRecord {
            slot_index: entry.slot_index,
            material_id: entry.material_id,
            name: name_str.to_owned(),
            archive: archive_bytes.to_vec(),
        });
    }
    Ok(out)
}

fn copy_layer_refs_from_ffi(entries: &[MaterialLayerRefV1]) -> Result<Vec<LayerMaterialRef>, i32> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.abi_version != ABI_VERSION || entry.record_size != LAYER_REF_V1_SIZE {
            return Err(INVALID);
        }
        out.push(LayerMaterialRef {
            layer_index: entry.layer_index,
            material_index: entry.material_index,
            layer_id: entry.layer_id,
        });
    }
    Ok(out)
}

fn copy_object_refs_from_ffi(
    entries: &[MaterialObjectRefV1],
) -> Result<Vec<ObjectMaterialRef>, i32> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.abi_version != ABI_VERSION
            || entry.record_size != OBJECT_REF_V1_SIZE
            || entry.flags != 0
        {
            return Err(INVALID);
        }
        out.push(ObjectMaterialRef {
            layer_index: entry.layer_index,
            material_index: entry.material_index,
            material_source: entry.material_source,
            object_id: entry.object_id,
        });
    }
    Ok(out)
}

fn admit_and_validate(
    manifest_limit: u32,
    materials: &[MaterialRecord],
    layer_refs: &[LayerMaterialRef],
    object_refs: &[ObjectMaterialRef],
) -> Result<Vec<OwnedMaterial>, i32> {
    if manifest_limit > MAX_MANIFEST_LIMIT {
        return Err(LIMIT);
    }
    let _ = checked_stream_total(
        materials.len(),
        layer_refs.len(),
        object_refs.len(),
        materials
            .iter()
            .map(|m| Ok((m.name.len(), m.archive.len()))),
    )?;

    let mut seen_slots: HashSet<i32> = HashSet::with_capacity(materials.len());
    let mut seen_mat_ids: HashSet<[u8; 16]> = HashSet::with_capacity(materials.len());
    let mut owned_materials = Vec::with_capacity(materials.len());

    for mat in materials {
        if mat.slot_index < 0 {
            return Err(INVALID);
        }
        if (mat.slot_index as u64) >= u64::from(manifest_limit) {
            return Err(INVALID);
        }
        if !seen_slots.insert(mat.slot_index) {
            return Err(INVALID);
        }
        if mat.material_id == [0u8; 16] || !seen_mat_ids.insert(mat.material_id) {
            return Err(INVALID);
        }
        if mat.name.len() > MAX_NAME_BYTES || mat.name.as_bytes().contains(&0) {
            return Err(INVALID);
        }
        if mat.archive.is_empty() || mat.archive.len() > MAX_ARCHIVE_BYTES {
            return Err(if mat.archive.len() > MAX_ARCHIVE_BYTES {
                LIMIT
            } else {
                INVALID
            });
        }
        let digest: [u8; 32] = Sha256::digest(&mat.archive).into();
        owned_materials.push(OwnedMaterial {
            slot_index: mat.slot_index,
            material_id: mat.material_id,
            name: mat.name.clone(),
            archive: mat.archive.clone(),
            archive_sha256: digest,
        });
    }
    // Canonical order by exact logical slot index; never renumber slots.
    owned_materials.sort_by_key(|m| m.slot_index);

    let mut seen_layer_ids: HashSet<[u8; 16]> = HashSet::with_capacity(layer_refs.len());
    let mut seen_layer_indices: HashSet<i32> = HashSet::with_capacity(layer_refs.len());
    for layer in layer_refs {
        if layer.layer_index < 0 || !seen_layer_indices.insert(layer.layer_index) {
            return Err(INVALID);
        }
        if layer.layer_id == [0u8; 16] || !seen_layer_ids.insert(layer.layer_id) {
            return Err(INVALID);
        }
        if layer.material_index < UNSET_INDEX {
            return Err(INVALID);
        }
        if layer.material_index >= 0 && !seen_slots.contains(&layer.material_index) {
            return Err(DANGLING_REF);
        }
    }

    let mut seen_object_ids: HashSet<[u8; 16]> = HashSet::with_capacity(object_refs.len());
    for obj in object_refs {
        if obj.object_id == [0u8; 16] || !seen_object_ids.insert(obj.object_id) {
            return Err(INVALID);
        }
        if !matches!(
            obj.material_source,
            MATERIAL_SOURCE_FROM_LAYER | MATERIAL_SOURCE_FROM_OBJECT | MATERIAL_SOURCE_FROM_PARENT
        ) {
            return Err(INVALID);
        }
        if obj.layer_index < UNSET_INDEX || obj.material_index < UNSET_INDEX {
            return Err(INVALID);
        }
        if obj.material_source == MATERIAL_SOURCE_FROM_LAYER
            && (obj.layer_index < 0 || !seen_layer_indices.contains(&obj.layer_index))
        {
            return Err(DANGLING_REF);
        }
        if obj.layer_index >= 0 && !seen_layer_indices.contains(&obj.layer_index) {
            return Err(DANGLING_REF);
        }
        if obj.material_index >= 0 && !seen_slots.contains(&obj.material_index) {
            return Err(DANGLING_REF);
        }
    }

    Ok(owned_materials)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn serialize_stream(
    token: u64,
    generation: u64,
    stream_kind: u32,
    manifest_limit: u32,
    materials: &[OwnedMaterial],
    layer_refs: &[LayerMaterialRef],
    object_refs: &[ObjectMaterialRef],
) -> Result<Vec<u8>, i32> {
    let mut total: usize = STREAM_HEADER_SIZE;
    for mat in materials {
        let rec_len = MATERIAL_RECORD_PREFIX_SIZE
            .checked_add(mat.name.len())
            .and_then(|n| n.checked_add(mat.archive.len()))
            .ok_or(LIMIT)?;
        if u32::try_from(rec_len).is_err() {
            return Err(LIMIT);
        }
        total = total.checked_add(rec_len).ok_or(LIMIT)?;
    }
    let layer_bytes = layer_refs
        .len()
        .checked_mul(LAYER_REF_RECORD_SIZE)
        .ok_or(LIMIT)?;
    let object_bytes = object_refs
        .len()
        .checked_mul(OBJECT_REF_RECORD_SIZE)
        .ok_or(LIMIT)?;
    total = total
        .checked_add(layer_bytes)
        .and_then(|n| n.checked_add(object_bytes))
        .ok_or(LIMIT)?;
    if total > MAX_STREAM_BYTES {
        return Err(LIMIT);
    }

    let mut out = Vec::with_capacity(total);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, STREAM_HEADER_SIZE as u32);
    put_u64(&mut out, token);
    put_u64(&mut out, generation);
    put_u32(&mut out, stream_kind);
    put_u32(&mut out, manifest_limit);
    put_u64(&mut out, materials.len() as u64);
    put_u64(&mut out, layer_refs.len() as u64);
    put_u64(&mut out, object_refs.len() as u64);
    put_u64(&mut out, 0);

    for mat in materials {
        let rec_len = (MATERIAL_RECORD_PREFIX_SIZE + mat.name.len() + mat.archive.len()) as u32;
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, rec_len);
        put_u32(&mut out, RECORD_KIND_MATERIAL);
        put_i32(&mut out, mat.slot_index);
        out.extend_from_slice(&mat.material_id);
        put_u64(&mut out, mat.name.len() as u64);
        put_u64(&mut out, mat.archive.len() as u64);
        out.extend_from_slice(&mat.archive_sha256);
        out.extend_from_slice(mat.name.as_bytes());
        out.extend_from_slice(&mat.archive);
    }

    for layer in layer_refs {
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, LAYER_REF_RECORD_SIZE as u32);
        put_u32(&mut out, RECORD_KIND_LAYER_REF);
        put_i32(&mut out, layer.layer_index);
        put_i32(&mut out, layer.material_index);
        put_u32(&mut out, 0);
        out.extend_from_slice(&layer.layer_id);
    }

    for obj in object_refs {
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, OBJECT_REF_RECORD_SIZE as u32);
        put_u32(&mut out, RECORD_KIND_OBJECT_REF);
        put_i32(&mut out, obj.layer_index);
        put_i32(&mut out, obj.material_index);
        put_u32(&mut out, obj.material_source);
        put_u64(&mut out, 0);
        out.extend_from_slice(&obj.object_id);
    }

    Ok(out)
}

/// Patch `token` (offset 8) and `generation` (offset 16) in an already-serialized
/// header before wrapping in `Arc`.
fn patch_stream_identity(bytes: &mut [u8], token: u64, generation: u64) -> Result<(), i32> {
    let tok_slot = bytes.get_mut(8..16).ok_or(CORRUPT)?;
    tok_slot.copy_from_slice(&token.to_le_bytes());
    let gen_slot = bytes.get_mut(16..24).ok_or(CORRUPT)?;
    gen_slot.copy_from_slice(&generation.to_le_bytes());
    Ok(())
}

/// Safe Rust wrapper: create an exact material archive snapshot token.
pub fn snapshot(
    manifest_limit: u32,
    requested_generation: u64,
    materials: &[MaterialRecord],
    layer_refs: &[LayerMaterialRef],
    object_refs: &[ObjectMaterialRef],
) -> Result<u64, i32> {
    let owned_materials = admit_and_validate(manifest_limit, materials, layer_refs, object_refs)?;
    let layer_arc: Arc<[LayerMaterialRef]> = Arc::from(layer_refs);
    let object_arc: Arc<[ObjectMaterialRef]> = Arc::from(object_refs);

    // Serialize outside the global store lock; header token/generation are patched on commit.
    let mut bytes = serialize_stream(
        0,
        requested_generation,
        STREAM_KIND_SNAPSHOT,
        manifest_limit,
        &owned_materials,
        layer_refs,
        object_refs,
    )?;

    let mut guard = store()?;
    let generation = if requested_generation != 0 {
        requested_generation
    } else {
        guard.next_generation
    };
    let (idx, slot_gen, token) = guard.allocate_slot()?;
    patch_stream_identity(&mut bytes, token, generation)?;
    if requested_generation == 0 {
        guard.next_generation = guard.next_generation.checked_add(1).ok_or(LIMIT)?;
    }

    let slot = guard.slots.get_mut(idx).ok_or(CORRUPT)?;
    slot.slot_gen = slot_gen;
    slot.entry = Some(ArchiveEntry {
        generation,
        layer_refs: layer_arc,
        object_refs: object_arc,
        bytes: Arc::new(bytes),
        active_leases: 0,
        closing: false,
        cancelled: false,
    });
    Ok(token)
}

#[cfg(test)]
type ReplaceCommitHook = Box<dyn Fn(u64) + Send + Sync>;
#[cfg(test)]
static REPLACE_COMMIT_HOOK: OnceLock<Mutex<Option<ReplaceCommitHook>>> = OnceLock::new();

#[cfg(test)]
fn run_replace_commit_hook(source_token: u64) {
    if source_token == 0 {
        return;
    }
    if let Some(cell) = REPLACE_COMMIT_HOOK.get() {
        if let Ok(guard) = cell.lock() {
            if let Some(hook) = guard.as_ref() {
                hook(source_token);
            }
        }
    }
}

/// Safe Rust wrapper: transactionally validate and publish a reference-safe replacement.
pub fn replace(
    source_token: u64,
    expected_source_generation: u64,
    inherit_source_refs: bool,
    target_manifest_limit: u32,
    materials: &[MaterialRecord],
    explicit_layer_refs: &[LayerMaterialRef],
    explicit_object_refs: &[ObjectMaterialRef],
) -> Result<u64, i32> {
    if inherit_source_refs
        && (source_token == 0
            || !explicit_layer_refs.is_empty()
            || !explicit_object_refs.is_empty())
    {
        return Err(INVALID);
    }

    let source_lease = if source_token != 0 {
        let lease = MaterialArchiveLease::acquire(source_token)?;
        if expected_source_generation != 0 && lease.generation() != expected_source_generation {
            return Err(STALE);
        }
        Some(lease)
    } else {
        None
    };

    let (effective_layers, effective_objects): (&[LayerMaterialRef], &[ObjectMaterialRef]) =
        if inherit_source_refs {
            let lease = source_lease.as_ref().ok_or(INVALID)?;
            (&lease.layer_refs, &lease.object_refs)
        } else {
            (explicit_layer_refs, explicit_object_refs)
        };

    let owned_materials = admit_and_validate(
        target_manifest_limit,
        materials,
        effective_layers,
        effective_objects,
    )?;

    let mut bytes = serialize_stream(
        0,
        0,
        STREAM_KIND_REPLACEMENT,
        target_manifest_limit,
        &owned_materials,
        effective_layers,
        effective_objects,
    )?;

    #[cfg(test)]
    run_replace_commit_hook(source_token);

    let layer_arc: Arc<[LayerMaterialRef]> = Arc::from(effective_layers);
    let object_arc: Arc<[ObjectMaterialRef]> = Arc::from(effective_objects);

    let mut guard = store()?;
    if let Some(lease) = &source_lease {
        let src = guard.slot_mut(lease.token())?;
        if src.cancelled || src.closing {
            return Err(CANCELLED);
        }
    }

    // Keep caller-supplied source generations independent of the shared allocator so a high
    // caller tag never exhausts `guard.next_generation`.
    let generation = guard.next_generation;
    let next_gen = generation.checked_add(1).ok_or(LIMIT)?;
    let (idx, slot_gen, token) = guard.allocate_slot()?;
    patch_stream_identity(&mut bytes, token, generation)?;
    guard.next_generation = next_gen;

    let slot = guard.slots.get_mut(idx).ok_or(CORRUPT)?;
    slot.slot_gen = slot_gen;
    slot.entry = Some(ArchiveEntry {
        generation,
        layer_refs: layer_arc,
        object_refs: object_arc,
        bytes: Arc::new(bytes),
        active_leases: 0,
        closing: false,
        cancelled: false,
    });
    Ok(token)
}

/// Safe Rust wrapper: read immutable serialized record stream for `token`.
pub fn read(token: u64) -> Result<Vec<u8>, i32> {
    let lease = MaterialArchiveLease::acquire(token)?;
    Ok(lease.bytes().to_vec())
}

/// Safe Rust wrapper: close, cancel pending work, and drain-release `token`.
pub fn release(token: u64) -> Result<(), i32> {
    let mut guard = store()?;
    let Some((idx, slot_gen)) = ArchiveStore::decode_token(token) else {
        return Err(ABSENT);
    };
    let Some(slot) = guard.slots.get_mut(idx) else {
        return Err(ABSENT);
    };
    if slot.slot_gen != slot_gen {
        return Err(ABSENT);
    }
    let Some(entry) = slot.entry.as_mut() else {
        return Err(ABSENT);
    };
    entry.closing = true;
    entry.cancelled = true;
    if entry.active_leases > 0 {
        return Err(BUSY);
    }
    slot.entry = None;
    Ok(())
}

// ---------------------------------------------------------------------- C ABI

#[no_mangle]
pub extern "C" fn narwhal_material_archive_abi() -> u32 {
    ABI_VERSION
}

/// Validate and publish an immutable exact material archive snapshot token.
/// Writes `*token` ONLY on `OK (0)`; on any failure `*token` is untouched.
///
/// # Safety
/// Descriptor validation runs before any pointer dereference or state change:
/// null pointers, misaligned `request`/`token`, overlapping `request`/`token` spans,
/// unknown `abi_version`, mismatched `record_size`, nonzero `flags`, count limits
/// (`MAX_MATERIALS`/`MAX_LAYER_REFS`/`MAX_OBJECT_REFS`), and stream byte limits
/// (`MAX_STREAM_BYTES`) are rejected before reading input arrays or writing `*token`.
/// Whenever a descriptor passes those checks, every nonzero array/buffer span must
/// address live, aligned, readable memory for its declared count/byte length and must not
/// alias writable `token`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_material_archive_snapshot_v1(
    request: *const MaterialArchiveSnapshotRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() || !is_aligned(request) || !is_aligned(token) {
        return INVALID;
    }
    let req_addr = request as usize;
    let tok_addr = token as usize;
    if ranges_overlap(
        tok_addr,
        size_of::<u64>(),
        req_addr,
        SNAPSHOT_REQ_V1_SIZE as usize,
    ) {
        return INVALID;
    }
    // SAFETY: non-null pointer; read_unaligned handles arbitrary caller framing before trust.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != SNAPSHOT_REQ_V1_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and verified exact record size.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 {
        return INVALID;
    }

    match catch_unwind(AssertUnwindSafe(|| -> Result<u64, i32> {
        let mats = read_borrowed_slice(req.materials, req.material_count, MAX_MATERIALS)?;
        if ranges_overlap(
            tok_addr,
            size_of::<u64>(),
            req.materials as usize,
            std::mem::size_of_val(mats),
        ) {
            return Err(INVALID);
        }
        let layers = read_borrowed_slice(req.layer_refs, req.layer_ref_count, MAX_LAYER_REFS)?;
        if ranges_overlap(
            tok_addr,
            size_of::<u64>(),
            req.layer_refs as usize,
            std::mem::size_of_val(layers),
        ) {
            return Err(INVALID);
        }
        let objs = read_borrowed_slice(req.object_refs, req.object_ref_count, MAX_OBJECT_REFS)?;
        if ranges_overlap(
            tok_addr,
            size_of::<u64>(),
            req.object_refs as usize,
            std::mem::size_of_val(objs),
        ) {
            return Err(INVALID);
        }

        let owned_mats = copy_materials_from_ffi(mats, layers.len(), objs.len(), tok_addr)?;
        let owned_layers = copy_layer_refs_from_ffi(layers)?;
        let owned_objs = copy_object_refs_from_ffi(objs)?;

        snapshot(
            req.manifest_limit,
            req.generation,
            &owned_mats,
            &owned_layers,
            &owned_objs,
        )
    })) {
        Ok(Ok(tok)) => {
            // SAFETY: caller provided aligned exclusive writable u64.
            unsafe { *token = tok };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Validate and publish a transactional reference-safe replacement archive token.
/// Writes `*token` ONLY on `OK (0)`; on any failure `*token` is untouched and no
/// replacement entry is created.
///
/// # Safety
/// Descriptor validation runs before any pointer dereference or state change (see
/// `narwhal_material_archive_snapshot_v1`). Whenever descriptors pass those checks, every
/// nonzero array/buffer span must address live, aligned, readable memory and must not
/// alias writable `token`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_material_archive_replace_v1(
    request: *const MaterialArchiveReplaceRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() || !is_aligned(request) || !is_aligned(token) {
        return INVALID;
    }
    let req_addr = request as usize;
    let tok_addr = token as usize;
    if ranges_overlap(
        tok_addr,
        size_of::<u64>(),
        req_addr,
        REPLACE_REQ_V1_SIZE as usize,
    ) {
        return INVALID;
    }
    // SAFETY: non-null pointer; read_unaligned handles arbitrary caller framing before trust.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != REPLACE_REQ_V1_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and verified exact record size.
    let req = unsafe { std::ptr::read(request) };
    if (req.flags & !FLAG_INHERIT_SOURCE_REFS) != 0 {
        return INVALID;
    }
    let inherit_source_refs = (req.flags & FLAG_INHERIT_SOURCE_REFS) != 0;

    match catch_unwind(AssertUnwindSafe(|| -> Result<u64, i32> {
        let mats = read_borrowed_slice(req.materials, req.material_count, MAX_MATERIALS)?;
        if ranges_overlap(
            tok_addr,
            size_of::<u64>(),
            req.materials as usize,
            std::mem::size_of_val(mats),
        ) {
            return Err(INVALID);
        }
        let layers = read_borrowed_slice(req.layer_refs, req.layer_ref_count, MAX_LAYER_REFS)?;
        if ranges_overlap(
            tok_addr,
            size_of::<u64>(),
            req.layer_refs as usize,
            std::mem::size_of_val(layers),
        ) {
            return Err(INVALID);
        }
        let objs = read_borrowed_slice(req.object_refs, req.object_ref_count, MAX_OBJECT_REFS)?;
        if ranges_overlap(
            tok_addr,
            size_of::<u64>(),
            req.object_refs as usize,
            std::mem::size_of_val(objs),
        ) {
            return Err(INVALID);
        }

        let owned_mats = copy_materials_from_ffi(mats, layers.len(), objs.len(), tok_addr)?;
        let owned_layers = copy_layer_refs_from_ffi(layers)?;
        let owned_objs = copy_object_refs_from_ffi(objs)?;

        replace(
            req.source_token,
            req.expected_source_generation,
            inherit_source_refs,
            req.target_manifest_limit,
            &owned_mats,
            &owned_layers,
            &owned_objs,
        )
    })) {
        Ok(Ok(tok)) => {
            // SAFETY: caller provided aligned exclusive writable u64.
            unsafe { *token = tok };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the immutable serialized archive stream for `token` under caller-capacity
/// semantics. Returns required byte length (>= 0), copying ONLY when `required <= capacity`.
/// Insufficient capacity (including `(NULL, 0)` query) leaves `output` untouched.
/// Errors return negated status codes (e.g. `-1` ABSENT, `-17` CANCELLED, `-3` INVALID).
///
/// # Safety
/// Null `output` with nonzero `capacity`, `capacity > MAX_OUTPUT_CAPACITY`, and address
/// wrap (`output + capacity`) are rejected before any memory access. Whenever descriptors
/// pass those checks and `capacity > 0`, `output` must address `capacity` writable bytes
/// exclusively for the duration of the call. Passing `(NULL, 0)` is a valid size query.
#[no_mangle]
pub unsafe extern "C" fn narwhal_material_archive_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0) || capacity > MAX_OUTPUT_CAPACITY {
        return -(INVALID as i64);
    }
    if capacity > 0 && (output as usize).checked_add(capacity).is_none() {
        return -(INVALID as i64);
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<usize, i32> {
        let lease = MaterialArchiveLease::acquire(token)?;
        let src = lease.bytes();
        let required = src.len();
        if required <= capacity && required > 0 {
            // SAFETY: capacity verified, output non-null, exclusive caller buffer.
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), output, required) };
        }
        Ok(required)
    })) {
        Ok(Ok(required)) => required as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Close, cancel pending work, and drain-release `token`.
/// Returns `OK (0)` when freed, `BUSY (15)` without freeing when active leases exist
/// (caller retains token and retries), `ABSENT (1)` for unknown/dead tokens.
#[no_mangle]
pub extern "C" fn narwhal_material_archive_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release(token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc as StdArc, Condvar};
    use std::time::Duration;

    fn test_id(byte: u8) -> [u8; 16] {
        [byte, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, byte.max(1)]
    }

    struct HookCleanup {
        proceed: StdArc<(Mutex<bool>, Condvar)>,
        hook_cell: &'static Mutex<Option<ReplaceCommitHook>>,
    }

    impl Drop for HookCleanup {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.proceed;
            if let Ok(mut ready) = lock.lock() {
                *ready = true;
                cvar.notify_all();
            }
            if let Ok(mut hook_guard) = self.hook_cell.lock() {
                *hook_guard = None;
            }
        }
    }

    #[test]
    fn in_flight_replace_observes_cancel_and_drains_busy_release() {
        let src_tok = snapshot(
            4,
            0,
            &[MaterialRecord {
                slot_index: 3,
                material_id: test_id(0x33),
                name: "M".into(),
                archive: b"archive-m3".to_vec(),
            }],
            &[LayerMaterialRef {
                layer_index: 0,
                material_index: 3,
                layer_id: test_id(0x11),
            }],
            &[ObjectMaterialRef {
                layer_index: 0,
                material_index: 3,
                material_source: MATERIAL_SOURCE_FROM_OBJECT,
                object_id: test_id(0x22),
            }],
        )
        .expect("snapshot");

        let entered = StdArc::new((Mutex::new(false), Condvar::new()));
        let proceed = StdArc::new((Mutex::new(false), Condvar::new()));
        let entered_c = StdArc::clone(&entered);
        let proceed_c = StdArc::clone(&proceed);

        let hook_cell = REPLACE_COMMIT_HOOK.get_or_init(|| Mutex::new(None));
        {
            let mut hook_guard = hook_cell.lock().expect("hook lock");
            *hook_guard = Some(Box::new(move |tok| {
                if tok == src_tok {
                    let (elock, ecvar) = &*entered_c;
                    if let Ok(mut g) = elock.lock() {
                        *g = true;
                        ecvar.notify_all();
                    }
                    let (plock, pcvar) = &*proceed_c;
                    if let Ok(mut g) = plock.lock() {
                        while !*g {
                            let (next, _) = pcvar
                                .wait_timeout(g, Duration::from_secs(5))
                                .expect("proceed wait");
                            g = next;
                        }
                    }
                }
            }));
        }

        let _cleanup = HookCleanup {
            proceed: StdArc::clone(&proceed),
            hook_cell,
        };

        let handle = std::thread::spawn(move || {
            replace(
                src_tok,
                0,
                true,
                4,
                &[MaterialRecord {
                    slot_index: 3,
                    material_id: test_id(0x33),
                    name: "M".into(),
                    archive: b"archive-m3-v2".to_vec(),
                }],
                &[],
                &[],
            )
        });

        let did_enter = {
            let (elock, ecvar) = &*entered;
            let mut g = elock.lock().expect("entered lock");
            while !*g {
                let (next, res) = ecvar
                    .wait_timeout(g, Duration::from_secs(5))
                    .expect("entered wait");
                g = next;
                if res.timed_out() {
                    break;
                }
            }
            *g
        };

        let (busy_rc, read_rc) = if did_enter {
            let busy = narwhal_material_archive_release_v1(src_tok);
            let read =
                unsafe { narwhal_material_archive_read_v1(src_tok, std::ptr::null_mut(), 0) };
            (busy, read)
        } else {
            (-1, -1)
        };

        {
            let (plock, pcvar) = &*proceed;
            let mut g = plock.lock().expect("proceed lock");
            *g = true;
            pcvar.notify_all();
        }
        let replace_res = handle.join().expect("join replace");
        {
            let mut hook_guard = hook_cell.lock().expect("hook lock");
            *hook_guard = None;
        }

        assert!(did_enter, "worker never reached commit hook");
        assert_eq!(busy_rc, BUSY);
        assert_eq!(read_rc, -(CANCELLED as i64));
        assert_eq!(replace_res, Err(CANCELLED));
        // Lease has drained; retry release must succeed and free.
        assert_eq!(narwhal_material_archive_release_v1(src_tok), OK);
        assert_eq!(narwhal_material_archive_release_v1(src_tok), ABSENT);
    }
}
