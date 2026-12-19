// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 tables: exact layer snapshot/replacement policy, validation, and versioned C ABI (v1).
//!
//! OURS: Admission, bounded-resource, and store/token lifecycle policy for archive-backed
//! layer snapshots and validated private layer-table replacement plans.
//!
//! This module does not link openNURBS or CPython: all openNURBS SDK operations stay in
//! `layer_archive.cpp`, while Rust owns UUID/index/gap/parent-hierarchy/current-layer/
//! object-reference validation, canonical `NWLYR01\0` payload encoding/decoding, and
//! generation-tagged token/lease/close-and-drain lifecycle state.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

pub const NLAR_ABI_VERSION: u32 = 1;

pub const NLAR_OK: i32 = 0;
pub const NLAR_MALFORMED: i32 = 1;
pub const NLAR_VERSION_MISMATCH: i32 = 2;
pub const NLAR_CAPACITY: i32 = 3;
pub const NLAR_STALE: i32 = 4;
pub const NLAR_BUSY: i32 = 5;
pub const NLAR_FAILED: i32 = 6;
pub const NLAR_CLOSED: i32 = 7;
pub const NLAR_CANCELLED: i32 = 8;
pub const NLAR_LIMIT: i32 = 9;
pub const NLAR_VALIDATION_FAILED: i32 = 10;

pub const NLAR_ERR_NONE: u32 = 0;
pub const NLAR_ERR_NIL_LAYER_UUID: u32 = 1;
pub const NLAR_ERR_DUPLICATE_UUID: u32 = 2;
pub const NLAR_ERR_DUPLICATE_INDEX: u32 = 3;
pub const NLAR_ERR_INDEX_OUT_OF_RANGE: u32 = 4;
pub const NLAR_ERR_MISSING_PARENT: u32 = 5;
pub const NLAR_ERR_SELF_PARENT: u32 = 6;
pub const NLAR_ERR_PARENT_CYCLE: u32 = 7;
pub const NLAR_ERR_MISSING_CURRENT_LAYER: u32 = 8;
pub const NLAR_ERR_DANGLING_OBJECT_LAYER: u32 = 9;
pub const NLAR_ERR_INVALID_UTF8: u32 = 10;
pub const NLAR_ERR_EMBEDDED_NUL: u32 = 11;
pub const NLAR_ERR_EMPTY_USER_KEY: u32 = 12;
pub const NLAR_ERR_NON_FINITE_VALUE: u32 = 13;
pub const NLAR_ERR_DUPLICATE_USER_KEY: u32 = 14;
pub const NLAR_ERR_INVALID_FLAGS: u32 = 15;

pub const NLAR_RESULT_SNAPSHOT: u32 = 1;
pub const NLAR_RESULT_REPLACE: u32 = 2;

pub const NLAR_FLAG_VISIBLE: u32 = 1;
pub const NLAR_FLAG_LOCKED: u32 = 2;
pub const NLAR_FLAGS_KNOWN: u32 = NLAR_FLAG_VISIBLE | NLAR_FLAG_LOCKED;

pub const NLAR_MAX_LAYERS: usize = 16_384;
pub const NLAR_MAX_SLOTS: u32 = 65_536;
pub const NLAR_MAX_OBJECTS: usize = 200_000;
pub const NLAR_MAX_USER_STRINGS_PER_LAYER: usize = 4_096;
pub const NLAR_MAX_NAME_BYTES: usize = 4_096;
pub const NLAR_MAX_USER_TEXT_BYTES: usize = 65_536;
pub const NLAR_MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;
pub const NLAR_MAX_TOTAL_BYTES: usize = 128 * 1024 * 1024;
pub const NLAR_MAX_ACTIVE_TOKENS: usize = 256;
pub const NLAR_MAX_RETAINED_BYTES: usize = 512 * 1024 * 1024;
pub const NLAR_MAX_OUTPUT_CAPACITY: usize = 256 * 1024 * 1024;
const MAX_STORES: usize = 64;
const KIND_TAG_STORE: u64 = 1;
const KIND_TAG_ENTRY: u64 = 2;

pub const PAYLOAD_MAGIC: &[u8; 8] = b"NWLYR01\0";
const PAYLOAD_HEADER_BYTES: usize = 8 + 4 + 4 + 16 + 4 + 4 + 4 + 4;
const NIL_UUID: [u8; 16] = [0u8; 16];

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NlarUserString {
    pub abi_version: u32,
    pub record_size: u32,
    pub key_ptr: *const u8,
    pub key_len: usize,
    pub value_ptr: *const u8,
    pub value_len: usize,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NlarLayerRecord {
    pub abi_version: u32,
    pub record_size: u32,
    pub id: [u8; 16],
    pub parent_id: [u8; 16],
    pub slot_index: u32,
    pub flags: u32,
    pub color_rgba: [u8; 4],
    pub plot_color_rgba: [u8; 4],
    pub linetype_index: i32,
    pub render_material_index: i32,
    pub plot_weight: f64,
    pub name_ptr: *const u8,
    pub name_len: usize,
    pub user_strings_ptr: *const NlarUserString,
    pub user_string_count: usize,
    pub archive_ptr: *const u8,
    pub archive_len: usize,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NlarSnapshotRequest {
    pub abi_version: u32,
    pub record_size: u32,
    pub current_layer_id: [u8; 16],
    pub slot_limit: u32,
    pub flags: u32,
    pub layers_ptr: *const NlarLayerRecord,
    pub layer_count: usize,
    pub object_layer_indices_ptr: *const i32,
    pub object_layer_index_count: usize,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NlarReplaceRequest {
    pub abi_version: u32,
    pub record_size: u32,
    pub source_token: u64,
    pub current_layer_id: [u8; 16],
    pub slot_limit: u32,
    pub flags: u32,
    pub layers_ptr: *const NlarLayerRecord,
    pub layer_count: usize,
    pub object_layer_indices_ptr: *const i32,
    pub object_layer_index_count: usize,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NlarResult {
    pub abi_version: u32,
    pub record_size: u32,
    pub status: i32,
    pub error_code: u32,
    pub token: u64,
    pub required_bytes: usize,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NlarReadResult {
    pub abi_version: u32,
    pub record_size: u32,
    pub status: i32,
    pub kind: u32,
    pub required_bytes: usize,
    pub written_bytes: usize,
    pub reserved: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerUserString {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerEntry {
    pub id: [u8; 16],
    pub parent_id: [u8; 16],
    pub slot_index: u32,
    pub flags: u32,
    pub color_rgba: [u8; 4],
    pub plot_color_rgba: [u8; 4],
    pub linetype_index: i32,
    pub render_material_index: i32,
    pub plot_weight: f64,
    pub name: String,
    pub user_strings: Vec<LayerUserString>,
    pub archive_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerTableSnapshot {
    pub current_layer_id: [u8; 16],
    pub slot_limit: u32,
    pub gap_slots: Vec<u32>,
    pub layers: Vec<LayerEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedPayload {
    pub kind: u32,
    pub snapshot: LayerTableSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyError {
    pub status: i32,
    pub error_code: u32,
}

impl PolicyError {
    const fn new(status: i32, error_code: u32) -> Self {
        Self { status, error_code }
    }
    const fn validation(error_code: u32) -> Self {
        Self {
            status: NLAR_VALIDATION_FAILED,
            error_code,
        }
    }
}

fn validate_utf8_no_nul(bytes: &[u8]) -> Result<String, PolicyError> {
    if bytes.contains(&0) {
        return Err(PolicyError::validation(NLAR_ERR_EMBEDDED_NUL));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| PolicyError::validation(NLAR_ERR_INVALID_UTF8))?;
    Ok(text.to_string())
}

/// Validates a layer table, its hierarchy, index gaps, current-layer reference,
/// and object layer references, returning a canonical snapshot sorted by `slot_index`
/// without ever renumbering any active layer's `slot_index`.
pub fn validate_layer_table(
    current_layer_id: [u8; 16],
    slot_limit: u32,
    entries: Vec<LayerEntry>,
    object_layer_indices: &[i32],
) -> Result<LayerTableSnapshot, PolicyError> {
    if entries.len() > NLAR_MAX_LAYERS {
        return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
    }
    if slot_limit > NLAR_MAX_SLOTS {
        return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
    }
    if object_layer_indices.len() > NLAR_MAX_OBJECTS {
        return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
    }

    let mut total_bytes: usize = 0;
    let mut id_to_idx: HashMap<[u8; 16], usize> = HashMap::with_capacity(entries.len());
    let mut used_slots: BTreeSet<u32> = BTreeSet::new();

    for (idx, entry) in entries.iter().enumerate() {
        if entry.id == NIL_UUID {
            return Err(PolicyError::validation(NLAR_ERR_NIL_LAYER_UUID));
        }
        if entry.flags & !NLAR_FLAGS_KNOWN != 0 {
            return Err(PolicyError::validation(NLAR_ERR_INVALID_FLAGS));
        }
        if !entry.plot_weight.is_finite() {
            return Err(PolicyError::validation(NLAR_ERR_NON_FINITE_VALUE));
        }
        if entry.name.len() > NLAR_MAX_NAME_BYTES {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }
        if entry.name.as_bytes().contains(&0) {
            return Err(PolicyError::validation(NLAR_ERR_EMBEDDED_NUL));
        }
        if entry.user_strings.len() > NLAR_MAX_USER_STRINGS_PER_LAYER {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }
        if entry.archive_bytes.len() > NLAR_MAX_ARCHIVE_BYTES {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }
        total_bytes = total_bytes
            .checked_add(entry.name.len())
            .and_then(|n| n.checked_add(entry.archive_bytes.len()))
            .ok_or(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;

        let mut seen_keys: HashSet<String> = HashSet::with_capacity(entry.user_strings.len());
        for us in &entry.user_strings {
            if us.key.is_empty() {
                return Err(PolicyError::validation(NLAR_ERR_EMPTY_USER_KEY));
            }
            if us.key.len() > NLAR_MAX_USER_TEXT_BYTES || us.value.len() > NLAR_MAX_USER_TEXT_BYTES
            {
                return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
            }
            if us.key.as_bytes().contains(&0) || us.value.as_bytes().contains(&0) {
                return Err(PolicyError::validation(NLAR_ERR_EMBEDDED_NUL));
            }
            // openNURBS ON_UserStringList keys are case-insensitive; reject case collisions
            // up front so replacement never silently drops a key in the SDK.
            if !seen_keys.insert(us.key.to_lowercase()) {
                return Err(PolicyError::validation(NLAR_ERR_DUPLICATE_USER_KEY));
            }
            total_bytes = total_bytes
                .checked_add(us.key.len())
                .and_then(|n| n.checked_add(us.value.len()))
                .ok_or(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
        }
        if total_bytes > NLAR_MAX_TOTAL_BYTES {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }

        if id_to_idx.insert(entry.id, idx).is_some() {
            return Err(PolicyError::validation(NLAR_ERR_DUPLICATE_UUID));
        }
        if entry.slot_index >= slot_limit {
            return Err(PolicyError::validation(NLAR_ERR_INDEX_OUT_OF_RANGE));
        }
        if !used_slots.insert(entry.slot_index) {
            return Err(PolicyError::validation(NLAR_ERR_DUPLICATE_INDEX));
        }
    }

    // Validate parent references and detect self-parent or parent cycles iteratively.
    let mut parent_indices: Vec<Option<usize>> = Vec::with_capacity(entries.len());
    for entry in &entries {
        if entry.parent_id == NIL_UUID {
            parent_indices.push(None);
        } else if entry.parent_id == entry.id {
            return Err(PolicyError::validation(NLAR_ERR_SELF_PARENT));
        } else {
            let p_idx = id_to_idx
                .get(&entry.parent_id)
                .copied()
                .ok_or(PolicyError::validation(NLAR_ERR_MISSING_PARENT))?;
            parent_indices.push(Some(p_idx));
        }
    }

    // 0 = unvisited, 1 = visiting (on active chain), 2 = verified acyclic
    let mut visit_state = vec![0u8; entries.len()];
    let mut chain: Vec<usize> = Vec::new();
    for start in 0..entries.len() {
        let Some(&initial_state) = visit_state.get(start) else {
            return Err(PolicyError::new(NLAR_FAILED, NLAR_ERR_NONE));
        };
        if initial_state != 0 {
            continue;
        }
        chain.clear();
        let mut cur = start;
        loop {
            if let Some(slot) = visit_state.get_mut(cur) {
                *slot = 1;
            }
            chain.push(cur);
            let next = match parent_indices.get(cur).copied().flatten() {
                Some(p) => p,
                None => break,
            };
            let next_state = visit_state.get(next).copied().unwrap_or(0);
            if next_state == 1 {
                return Err(PolicyError::validation(NLAR_ERR_PARENT_CYCLE));
            }
            if next_state == 2 {
                break;
            }
            cur = next;
        }
        for node in &chain {
            if let Some(slot) = visit_state.get_mut(*node) {
                *slot = 2;
            }
        }
    }

    if current_layer_id != NIL_UUID && !id_to_idx.contains_key(&current_layer_id) {
        return Err(PolicyError::validation(NLAR_ERR_MISSING_CURRENT_LAYER));
    }

    for &obj_layer in object_layer_indices {
        let Ok(slot_u32) = u32::try_from(obj_layer) else {
            return Err(PolicyError::validation(NLAR_ERR_DANGLING_OBJECT_LAYER));
        };
        if !used_slots.contains(&slot_u32) {
            return Err(PolicyError::validation(NLAR_ERR_DANGLING_OBJECT_LAYER));
        }
    }

    let mut by_slot: BTreeMap<u32, LayerEntry> = BTreeMap::new();
    for entry in entries {
        by_slot.insert(entry.slot_index, entry);
    }
    let sorted_layers: Vec<LayerEntry> = by_slot.into_values().collect();
    let mut gap_slots = Vec::new();
    for slot in 0..slot_limit {
        if !used_slots.contains(&slot) {
            gap_slots.push(slot);
        }
    }

    Ok(LayerTableSnapshot {
        current_layer_id,
        slot_limit,
        gap_slots,
        layers: sorted_layers,
    })
}

/// Encodes a validated `LayerTableSnapshot` into canonical `NWLYR01\0` wire bytes.
pub fn encode_payload(kind: u32, snap: &LayerTableSnapshot) -> Result<Vec<u8>, PolicyError> {
    if kind != NLAR_RESULT_SNAPSHOT && kind != NLAR_RESULT_REPLACE {
        return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    }
    let layer_count = u32::try_from(snap.layers.len())
        .map_err(|_| PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
    let gap_count = u32::try_from(snap.gap_slots.len())
        .map_err(|_| PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;

    let mut out = Vec::with_capacity(PAYLOAD_HEADER_BYTES + snap.gap_slots.len() * 4);
    out.extend_from_slice(PAYLOAD_MAGIC);
    out.extend_from_slice(&NLAR_ABI_VERSION.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&snap.current_layer_id);
    out.extend_from_slice(&snap.slot_limit.to_le_bytes());
    out.extend_from_slice(&layer_count.to_le_bytes());
    out.extend_from_slice(&gap_count.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    for &gap in &snap.gap_slots {
        out.extend_from_slice(&gap.to_le_bytes());
    }
    for layer in &snap.layers {
        out.extend_from_slice(&layer.id);
        out.extend_from_slice(&layer.parent_id);
        out.extend_from_slice(&layer.slot_index.to_le_bytes());
        out.extend_from_slice(&layer.flags.to_le_bytes());
        out.extend_from_slice(&layer.color_rgba);
        out.extend_from_slice(&layer.plot_color_rgba);
        out.extend_from_slice(&layer.linetype_index.to_le_bytes());
        out.extend_from_slice(&layer.render_material_index.to_le_bytes());
        out.extend_from_slice(&layer.plot_weight.to_bits().to_le_bytes());

        let name_len = u32::try_from(layer.name.len())
            .map_err(|_| PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(layer.name.as_bytes());

        let us_count = u32::try_from(layer.user_strings.len())
            .map_err(|_| PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
        out.extend_from_slice(&us_count.to_le_bytes());
        for us in &layer.user_strings {
            let k_len = u32::try_from(us.key.len())
                .map_err(|_| PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
            let v_len = u32::try_from(us.value.len())
                .map_err(|_| PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
            out.extend_from_slice(&k_len.to_le_bytes());
            out.extend_from_slice(us.key.as_bytes());
            out.extend_from_slice(&v_len.to_le_bytes());
            out.extend_from_slice(us.value.as_bytes());
        }

        let arch_len = u32::try_from(layer.archive_bytes.len())
            .map_err(|_| PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
        out.extend_from_slice(&arch_len.to_le_bytes());
        out.extend_from_slice(&layer.archive_bytes);
    }

    if out.len() > NLAR_MAX_OUTPUT_CAPACITY {
        return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
    }
    Ok(out)
}

struct PayloadReader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> PayloadReader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], PolicyError> {
        let end = self
            .at
            .checked_add(len)
            .ok_or(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE))?;
        let slice = self
            .data
            .get(self.at..end)
            .ok_or(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE))?;
        self.at = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, PolicyError> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b
            .try_into()
            .map_err(|_| PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE))?;
        Ok(u32::from_le_bytes(arr))
    }

    fn i32(&mut self) -> Result<i32, PolicyError> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b
            .try_into()
            .map_err(|_| PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE))?;
        Ok(i32::from_le_bytes(arr))
    }

    fn u64(&mut self) -> Result<u64, PolicyError> {
        let b = self.take(8)?;
        let arr: [u8; 8] = b
            .try_into()
            .map_err(|_| PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE))?;
        Ok(u64::from_le_bytes(arr))
    }

    fn uuid(&mut self) -> Result<[u8; 16], PolicyError> {
        let b = self.take(16)?;
        b.try_into()
            .map_err(|_| PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE))
    }

    fn rgba(&mut self) -> Result<[u8; 4], PolicyError> {
        let b = self.take(4)?;
        b.try_into()
            .map_err(|_| PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE))
    }
}

/// Decodes and validates a canonical `NWLYR01\0` payload back into structured records.
pub fn decode_payload(data: &[u8]) -> Result<DecodedPayload, PolicyError> {
    if data.len() > NLAR_MAX_OUTPUT_CAPACITY {
        return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
    }
    let mut r = PayloadReader { data, at: 0 };
    if r.take(8)? != PAYLOAD_MAGIC {
        return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    }
    let version = r.u32()?;
    if version != NLAR_ABI_VERSION {
        return Err(PolicyError::new(NLAR_VERSION_MISMATCH, NLAR_ERR_NONE));
    }
    let kind = r.u32()?;
    if kind != NLAR_RESULT_SNAPSHOT && kind != NLAR_RESULT_REPLACE {
        return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    }
    let current_layer_id = r.uuid()?;
    let slot_limit = r.u32()?;
    if slot_limit > NLAR_MAX_SLOTS {
        return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
    }
    let layer_count = r.u32()? as usize;
    let gap_count = r.u32()? as usize;
    let reserved = r.u32()?;
    if reserved != 0 || layer_count > NLAR_MAX_LAYERS || gap_count > NLAR_MAX_SLOTS as usize {
        return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    }

    let mut gap_slots = Vec::with_capacity(gap_count.min(1024));
    let mut prev_gap: Option<u32> = None;
    for _ in 0..gap_count {
        let gap = r.u32()?;
        if gap >= slot_limit || prev_gap.is_some_and(|p| gap <= p) {
            return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
        }
        prev_gap = Some(gap);
        gap_slots.push(gap);
    }

    let mut layers = Vec::with_capacity(layer_count.min(1024));
    let mut prev_slot: Option<u32> = None;
    let mut total_bytes: usize = 0;
    let charge_budget = |total: &mut usize, add: usize| -> Result<(), PolicyError> {
        let next = total
            .checked_add(add)
            .ok_or(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
        if next > NLAR_MAX_TOTAL_BYTES {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }
        *total = next;
        Ok(())
    };
    for _ in 0..layer_count {
        charge_budget(&mut total_bytes, size_of::<LayerEntry>())?;
        let id = r.uuid()?;
        let parent_id = r.uuid()?;
        let slot_index = r.u32()?;
        if prev_slot.is_some_and(|p| slot_index <= p) {
            return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
        }
        prev_slot = Some(slot_index);
        let flags = r.u32()?;
        if (flags & !NLAR_FLAGS_KNOWN) != 0 {
            return Err(PolicyError::new(
                NLAR_VALIDATION_FAILED,
                NLAR_ERR_INVALID_FLAGS,
            ));
        }
        let color_rgba = r.rgba()?;
        let plot_color_rgba = r.rgba()?;
        let linetype_index = r.i32()?;
        let render_material_index = r.i32()?;
        let plot_weight = f64::from_bits(r.u64()?);
        if !plot_weight.is_finite() {
            return Err(PolicyError::new(
                NLAR_VALIDATION_FAILED,
                NLAR_ERR_NON_FINITE_VALUE,
            ));
        }

        let name_len = r.u32()? as usize;
        if name_len > NLAR_MAX_NAME_BYTES {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }
        charge_budget(&mut total_bytes, name_len)?;
        let name = validate_utf8_no_nul(r.take(name_len)?)?;

        let us_count = r.u32()? as usize;
        if us_count > NLAR_MAX_USER_STRINGS_PER_LAYER {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }
        let us_vec_bytes = us_count
            .checked_mul(size_of::<LayerUserString>())
            .ok_or(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE))?;
        charge_budget(&mut total_bytes, us_vec_bytes)?;
        let mut user_strings = Vec::with_capacity(us_count.min(64));
        let mut seen_keys = HashSet::with_capacity(us_count.min(64));
        for _ in 0..us_count {
            let k_len = r.u32()? as usize;
            if k_len > NLAR_MAX_USER_TEXT_BYTES {
                return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
            }
            charge_budget(&mut total_bytes, k_len)?;
            let key = validate_utf8_no_nul(r.take(k_len)?)?;
            if key.is_empty() {
                return Err(PolicyError::new(
                    NLAR_VALIDATION_FAILED,
                    NLAR_ERR_EMPTY_USER_KEY,
                ));
            }
            if !seen_keys.insert(key.to_ascii_lowercase()) {
                return Err(PolicyError::new(
                    NLAR_VALIDATION_FAILED,
                    NLAR_ERR_DUPLICATE_USER_KEY,
                ));
            }
            let v_len = r.u32()? as usize;
            if v_len > NLAR_MAX_USER_TEXT_BYTES {
                return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
            }
            charge_budget(&mut total_bytes, v_len)?;
            let value = validate_utf8_no_nul(r.take(v_len)?)?;
            user_strings.push(LayerUserString { key, value });
        }

        let arch_len = r.u32()? as usize;
        if arch_len > NLAR_MAX_ARCHIVE_BYTES {
            return Err(PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE));
        }
        charge_budget(&mut total_bytes, arch_len)?;
        let archive_bytes = r.take(arch_len)?.to_vec();

        layers.push(LayerEntry {
            id,
            parent_id,
            slot_index,
            flags,
            color_rgba,
            plot_color_rgba,
            linetype_index,
            render_material_index,
            plot_weight,
            name,
            user_strings,
            archive_bytes,
        });
    }

    if r.at != data.len() {
        return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    }

    let validated = validate_layer_table(current_layer_id, slot_limit, layers, &[])?;
    if validated.gap_slots != gap_slots {
        return Err(PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    }

    Ok(DecodedPayload {
        kind,
        snapshot: validated,
    })
}

// ------------------------------------------------------------------ Store & Token Registry

struct TokenEntry {
    generation: u32,
    kind: u32,
    payload: Vec<u8>,
    retained_bytes: usize,
    active_leases: u32,
    cancelled: bool,
}

struct Store {
    generation: u32,
    closing: bool,
    entries: Vec<Option<TokenEntry>>,
}

struct Registry {
    next_store_gen: u32,
    next_token_gen: u32,
    retained_bytes: usize,
    stores: Vec<Option<Store>>,
}

impl Registry {
    const fn new() -> Self {
        Self {
            next_store_gen: 1,
            next_token_gen: 1,
            retained_bytes: 0,
            stores: Vec::new(),
        }
    }

    fn ensure_default_store(&mut self) -> Result<&mut Store, i32> {
        if self.stores.is_empty() {
            let Some(gen_id) = self.alloc_store_gen() else {
                return Err(NLAR_LIMIT);
            };
            self.stores.push(Some(Store {
                generation: gen_id,
                closing: false,
                entries: Vec::new(),
            }));
        }
        self.stores
            .first_mut()
            .and_then(Option::as_mut)
            .ok_or(NLAR_FAILED)
    }

    fn alloc_store_gen(&mut self) -> Option<u32> {
        let g = self.next_store_gen;
        self.next_store_gen = g.checked_add(1)?;
        Some(g)
    }

    fn alloc_token_gen(&mut self) -> Option<u32> {
        let g = self.next_token_gen;
        self.next_token_gen = g.checked_add(1)?;
        Some(g)
    }

    fn store_mut_by_token(&mut self, store_token: u64) -> Result<(usize, &mut Store), i32> {
        if store_token == 0 || (store_token >> 60) != KIND_TAG_STORE {
            return Err(NLAR_STALE);
        }
        let slot = ((store_token >> 32) & 0x0FFF_FFFF) as usize;
        let gen_id = (store_token & 0xFFFF_FFFF) as u32;
        if slot == 0 || gen_id == 0 {
            return Err(NLAR_STALE);
        }
        let store = self
            .stores
            .get_mut(slot)
            .and_then(Option::as_mut)
            .filter(|s| s.generation == gen_id)
            .ok_or(NLAR_STALE)?;
        Ok((slot, store))
    }
}

fn decode_token_parts(token: u64) -> Option<(usize, usize, u32)> {
    if token == 0 || (token >> 60) != KIND_TAG_ENTRY {
        return None;
    }
    let store_slot = ((token >> 48) & 0x0FFF) as usize;
    let entry_slot = ((token >> 32) & 0xFFFF) as usize;
    let gen_id = (token & 0xFFFF_FFFF) as u32;
    if gen_id == 0 {
        return None;
    }
    Some((store_slot, entry_slot, gen_id))
}

fn encode_token(store_slot: usize, entry_slot: usize, gen_id: u32) -> u64 {
    (KIND_TAG_ENTRY << 60)
        | (((store_slot as u64) & 0x0FFF) << 48)
        | (((entry_slot as u64) & 0xFFFF) << 32)
        | (gen_id as u64)
}

fn encode_store_token(store_slot: usize, gen_id: u32) -> u64 {
    (KIND_TAG_STORE << 60) | (((store_slot as u64) & 0x0FFF_FFFF) << 32) | (gen_id as u64)
}

impl Registry {
    fn get_store_mut(&mut self, store_slot: usize) -> Result<&mut Store, i32> {
        if store_slot == 0 {
            self.ensure_default_store()
        } else {
            self.stores
                .get_mut(store_slot)
                .and_then(Option::as_mut)
                .ok_or(NLAR_STALE)
        }
    }

    fn insert_entry(
        &mut self,
        store_slot: usize,
        expected_store_gen: Option<u32>,
        kind: u32,
        mut payload: Vec<u8>,
    ) -> Result<u64, i32> {
        // Check store existence and closing lifecycle BEFORE budget/slot admission.
        let (pos, next_retained, entry_bytes) = {
            let store = self.get_store_mut(store_slot)?;
            if let Some(g) = expected_store_gen {
                if store.generation != g {
                    return Err(NLAR_STALE);
                }
            }
            if store.closing {
                return Err(NLAR_CLOSED);
            }
            let pos = store
                .entries
                .iter()
                .position(Option::is_none)
                .unwrap_or(store.entries.len());
            if pos >= NLAR_MAX_ACTIVE_TOKENS {
                return Err(NLAR_LIMIT);
            }
            payload.shrink_to_fit();
            let entry_bytes = size_of::<TokenEntry>()
                .checked_add(payload.capacity())
                .ok_or(NLAR_LIMIT)?;
            let next_retained = self
                .retained_bytes
                .checked_add(entry_bytes)
                .ok_or(NLAR_LIMIT)?;
            if next_retained > NLAR_MAX_RETAINED_BYTES {
                return Err(NLAR_LIMIT);
            }
            (pos, next_retained, entry_bytes)
        };

        let Some(gen_id) = self.alloc_token_gen() else {
            return Err(NLAR_LIMIT);
        };
        let store = self.get_store_mut(store_slot)?;
        let entry = TokenEntry {
            generation: gen_id,
            kind,
            payload,
            retained_bytes: entry_bytes,
            active_leases: 0,
            cancelled: false,
        };
        if pos == store.entries.len() {
            store.entries.push(Some(entry));
        } else if let Some(slot) = store.entries.get_mut(pos) {
            *slot = Some(entry);
        } else {
            return Err(NLAR_FAILED);
        }
        self.retained_bytes = next_retained;
        Ok(encode_token(store_slot, pos, gen_id))
    }

    fn find_entry(&self, token: u64) -> Result<(usize, usize, bool, &TokenEntry), i32> {
        let (store_slot, entry_slot, gen_id) = decode_token_parts(token).ok_or(NLAR_STALE)?;
        let store = self
            .stores
            .get(store_slot)
            .and_then(Option::as_ref)
            .ok_or(NLAR_STALE)?;
        let entry = store
            .entries
            .get(entry_slot)
            .and_then(Option::as_ref)
            .filter(|e| e.generation == gen_id)
            .ok_or(NLAR_STALE)?;
        Ok((store_slot, entry_slot, store.closing, entry))
    }

    fn find_entry_mut(&mut self, token: u64) -> Result<(bool, &mut TokenEntry), i32> {
        let (store_slot, entry_slot, gen_id) = decode_token_parts(token).ok_or(NLAR_STALE)?;
        let store = self
            .stores
            .get_mut(store_slot)
            .and_then(Option::as_mut)
            .ok_or(NLAR_STALE)?;
        let closing = store.closing;
        let entry = store
            .entries
            .get_mut(entry_slot)
            .and_then(Option::as_mut)
            .filter(|e| e.generation == gen_id)
            .ok_or(NLAR_STALE)?;
        Ok((closing, entry))
    }
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());

fn with_registry<T>(f: impl FnOnce(&mut Registry) -> Result<T, i32>) -> Result<T, i32> {
    match REGISTRY.lock() {
        Ok(mut guard) => f(&mut guard),
        Err(_) => Err(NLAR_FAILED),
    }
}

// ------------------------------------------------------------------ C ABI Helpers

fn ranges_overlap(a_ptr: usize, a_len: usize, b_ptr: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a_ptr.saturating_add(a_len);
    let b_end = b_ptr.saturating_add(b_len);
    a_ptr < b_end && b_ptr < a_end
}

fn check_ptr_aligned_nonnull<T>(ptr: *const T) -> Result<(), i32> {
    if ptr.is_null() {
        return Err(NLAR_MALFORMED);
    }
    let addr = ptr as usize;
    if !addr.is_multiple_of(align_of::<T>()) {
        return Err(NLAR_MALFORMED);
    }
    if addr.checked_add(size_of::<T>()).is_none() {
        return Err(NLAR_MALFORMED);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum AbiCheckErr {
    Write(i32),
    NoWrite(i32),
}

impl From<AbiCheckErr> for PolicyError {
    fn from(err: AbiCheckErr) -> Self {
        match err {
            AbiCheckErr::Write(s) | AbiCheckErr::NoWrite(s) => PolicyError::new(s, NLAR_ERR_NONE),
        }
    }
}

unsafe fn checked_slice<'a, T>(
    ptr: *const T,
    count: usize,
    max_count: usize,
    out_range: (usize, usize),
) -> Result<&'a [T], AbiCheckErr> {
    if count == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(AbiCheckErr::NoWrite(NLAR_MALFORMED));
    }
    let addr = ptr as usize;
    if !addr.is_multiple_of(align_of::<T>()) {
        return Err(AbiCheckErr::NoWrite(NLAR_MALFORMED));
    }
    let byte_len = count
        .checked_mul(size_of::<T>())
        .ok_or(AbiCheckErr::NoWrite(NLAR_MALFORMED))?;
    if byte_len > isize::MAX as usize || addr.checked_add(byte_len).is_none() {
        return Err(AbiCheckErr::NoWrite(NLAR_MALFORMED));
    }
    if ranges_overlap(addr, byte_len, out_range.0, out_range.1) {
        return Err(AbiCheckErr::NoWrite(NLAR_MALFORMED));
    }
    if count > max_count {
        return Err(AbiCheckErr::Write(NLAR_LIMIT));
    }
    Ok(std::slice::from_raw_parts(ptr, count))
}

unsafe fn checked_slice_structural<'a, T>(
    ptr: *const T,
    count: usize,
    out_range: (usize, usize),
) -> Result<&'a [T], AbiCheckErr> {
    checked_slice(ptr, count, usize::MAX, out_range)
}

unsafe fn check_raw_layers_structural(
    raw_layers: &[NlarLayerRecord],
    out_range: (usize, usize),
) -> Result<(), (bool, PolicyError)> {
    let no_write = || (false, PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    for rec in raw_layers {
        if rec.record_size as usize != size_of::<NlarLayerRecord>() || rec.reserved != 0 {
            return Err(no_write());
        }
        let _ = checked_slice_structural(rec.name_ptr, rec.name_len, out_range)
            .map_err(|_| no_write())?;
        let raw_us =
            checked_slice_structural(rec.user_strings_ptr, rec.user_string_count, out_range)
                .map_err(|_| no_write())?;
        for us in raw_us {
            if us.record_size as usize != size_of::<NlarUserString>()
                || us.flags != 0
                || us.reserved != 0
            {
                return Err(no_write());
            }
            let _ = checked_slice_structural(us.key_ptr, us.key_len, out_range)
                .map_err(|_| no_write())?;
            let _ = checked_slice_structural(us.value_ptr, us.value_len, out_range)
                .map_err(|_| no_write())?;
        }
        let _ = checked_slice_structural(rec.archive_ptr, rec.archive_len, out_range)
            .map_err(|_| no_write())?;
    }
    Ok(())
}

unsafe fn extract_entries_from_raw(
    raw_layers: &[NlarLayerRecord],
    out_range: (usize, usize),
) -> Result<Vec<LayerEntry>, (bool, PolicyError)> {
    let no_write = || (false, PolicyError::new(NLAR_MALFORMED, NLAR_ERR_NONE));
    let mut entries = Vec::with_capacity(raw_layers.len());
    let mut total_bytes: usize = 0;
    let charge_budget = |total: &mut usize, add: usize| -> Result<(), (bool, PolicyError)> {
        let next = total
            .checked_add(add)
            .ok_or((true, PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE)))?;
        if next > NLAR_MAX_TOTAL_BYTES {
            return Err((true, PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE)));
        }
        *total = next;
        Ok(())
    };
    for rec in raw_layers {
        if rec.abi_version != NLAR_ABI_VERSION {
            return Err((true, PolicyError::new(NLAR_VERSION_MISMATCH, NLAR_ERR_NONE)));
        }
        if rec.name_len > NLAR_MAX_NAME_BYTES
            || rec.user_string_count > NLAR_MAX_USER_STRINGS_PER_LAYER
            || rec.archive_len > NLAR_MAX_ARCHIVE_BYTES
        {
            return Err((true, PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE)));
        }
        let name_bytes = checked_slice_structural(rec.name_ptr, rec.name_len, out_range)
            .map_err(|_| no_write())?;
        charge_budget(&mut total_bytes, name_bytes.len())?;
        let name = validate_utf8_no_nul(name_bytes).map_err(|e| (true, e))?;

        let raw_us =
            checked_slice_structural(rec.user_strings_ptr, rec.user_string_count, out_range)
                .map_err(|_| no_write())?;
        let mut user_strings = Vec::with_capacity(raw_us.len());
        for us in raw_us {
            if us.abi_version != NLAR_ABI_VERSION {
                return Err((true, PolicyError::new(NLAR_VERSION_MISMATCH, NLAR_ERR_NONE)));
            }
            if us.key_len > NLAR_MAX_USER_TEXT_BYTES || us.value_len > NLAR_MAX_USER_TEXT_BYTES {
                return Err((true, PolicyError::new(NLAR_LIMIT, NLAR_ERR_NONE)));
            }
            let key_bytes = checked_slice_structural(us.key_ptr, us.key_len, out_range)
                .map_err(|_| no_write())?;
            let val_bytes = checked_slice_structural(us.value_ptr, us.value_len, out_range)
                .map_err(|_| no_write())?;
            charge_budget(&mut total_bytes, key_bytes.len())?;
            charge_budget(&mut total_bytes, val_bytes.len())?;
            let key = validate_utf8_no_nul(key_bytes).map_err(|e| (true, e))?;
            let value = validate_utf8_no_nul(val_bytes).map_err(|e| (true, e))?;
            user_strings.push(LayerUserString { key, value });
        }

        let arch_bytes = checked_slice_structural(rec.archive_ptr, rec.archive_len, out_range)
            .map_err(|_| no_write())?;
        charge_budget(&mut total_bytes, arch_bytes.len())?;
        entries.push(LayerEntry {
            id: rec.id,
            parent_id: rec.parent_id,
            slot_index: rec.slot_index,
            flags: rec.flags,
            color_rgba: rec.color_rgba,
            plot_color_rgba: rec.plot_color_rgba,
            linetype_index: rec.linetype_index,
            render_material_index: rec.render_material_index,
            plot_weight: rec.plot_weight,
            name,
            user_strings,
            archive_bytes: arch_bytes.to_vec(),
        });
    }
    Ok(entries)
}

fn write_nlar_result(out_result: *mut NlarResult, value: NlarResult) {
    if !out_result.is_null() {
        // SAFETY: caller verified non-null, aligned, non-overlapping NlarResult.
        unsafe { *out_result = value };
    }
}

fn make_result(status: i32, error_code: u32, token: u64, required_bytes: usize) -> NlarResult {
    NlarResult {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarResult>() as u32,
        status,
        error_code,
        token,
        required_bytes,
        reserved: 0,
    }
}

fn make_read_result(
    status: i32,
    kind: u32,
    required_bytes: usize,
    written_bytes: usize,
) -> NlarReadResult {
    NlarReadResult {
        abi_version: NLAR_ABI_VERSION,
        record_size: size_of::<NlarReadResult>() as u32,
        status,
        kind,
        required_bytes,
        written_bytes,
        reserved: 0,
    }
}

unsafe fn run_snapshot_impl(
    store_slot_req: Option<u64>,
    request: *const NlarSnapshotRequest,
    out_result: *mut NlarResult,
) -> i32 {
    if check_ptr_aligned_nonnull(out_result as *const NlarResult).is_err() {
        return NLAR_MALFORMED;
    }
    let out_range = (out_result as usize, size_of::<NlarResult>());

    if check_ptr_aligned_nonnull(request).is_err()
        || ranges_overlap(
            request as usize,
            size_of::<NlarSnapshotRequest>(),
            out_range.0,
            out_range.1,
        )
    {
        return NLAR_MALFORMED;
    }
    let req = *request;
    if req.abi_version != NLAR_ABI_VERSION {
        // For descriptors with v1 layout size, enforce non-overlap BEFORE writing version error.
        if req.record_size as usize == size_of::<NlarSnapshotRequest>()
            && (checked_slice_structural(req.layers_ptr, req.layer_count, out_range).is_err()
                || checked_slice_structural(
                    req.object_layer_indices_ptr,
                    req.object_layer_index_count,
                    out_range,
                )
                .is_err())
        {
            return NLAR_MALFORMED;
        }
        write_nlar_result(
            out_result,
            make_result(NLAR_VERSION_MISMATCH, NLAR_ERR_NONE, 0, 0),
        );
        return NLAR_VERSION_MISMATCH;
    }
    if req.record_size as usize != size_of::<NlarSnapshotRequest>()
        || req.flags != 0
        || req.reserved != 0
    {
        return NLAR_MALFORMED;
    }

    let raw_layers = match checked_slice_structural(req.layers_ptr, req.layer_count, out_range) {
        Ok(s) => s,
        Err(AbiCheckErr::Write(s)) if s != NLAR_MALFORMED => {
            write_nlar_result(out_result, make_result(s, NLAR_ERR_NONE, 0, 0));
            return s;
        }
        Err(AbiCheckErr::Write(s) | AbiCheckErr::NoWrite(s)) => return s,
    };
    let obj_indices = match checked_slice_structural(
        req.object_layer_indices_ptr,
        req.object_layer_index_count,
        out_range,
    ) {
        Ok(s) => s,
        Err(AbiCheckErr::Write(s)) if s != NLAR_MALFORMED => {
            write_nlar_result(out_result, make_result(s, NLAR_ERR_NONE, 0, 0));
            return s;
        }
        Err(AbiCheckErr::Write(s) | AbiCheckErr::NoWrite(s)) => return s,
    };

    if let Err((do_write, err)) = check_raw_layers_structural(raw_layers, out_range) {
        if do_write {
            write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
        }
        return err.status;
    }

    if raw_layers.len() > NLAR_MAX_LAYERS || obj_indices.len() > NLAR_MAX_OBJECTS {
        write_nlar_result(out_result, make_result(NLAR_LIMIT, NLAR_ERR_NONE, 0, 0));
        return NLAR_LIMIT;
    }

    let entries = match extract_entries_from_raw(raw_layers, out_range) {
        Ok(e) => e,
        Err((do_write, err)) => {
            if do_write {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
            }
            return err.status;
        }
    };

    let snapshot =
        match validate_layer_table(req.current_layer_id, req.slot_limit, entries, obj_indices) {
            Ok(s) => s,
            Err(err) => {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
                return err.status;
            }
        };

    let payload = match encode_payload(NLAR_RESULT_SNAPSHOT, &snapshot) {
        Ok(p) => p,
        Err(err) => {
            write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
            return err.status;
        }
    };
    let required_bytes = payload.len();

    let insert_res = with_registry(|reg| {
        let (store_slot, expected_gen) = match store_slot_req {
            None => (0, None),
            Some(st) => {
                let (slot, store) = reg.store_mut_by_token(st)?;
                (slot, Some(store.generation))
            }
        };
        reg.insert_entry(store_slot, expected_gen, NLAR_RESULT_SNAPSHOT, payload)
    });

    match insert_res {
        Ok(token) => {
            write_nlar_result(
                out_result,
                make_result(NLAR_OK, NLAR_ERR_NONE, token, required_bytes),
            );
            NLAR_OK
        }
        Err(status) => {
            write_nlar_result(out_result, make_result(status, NLAR_ERR_NONE, 0, 0));
            status
        }
    }
}

unsafe fn run_replace_impl(
    store_slot_req: Option<u64>,
    request: *const NlarReplaceRequest,
    out_result: *mut NlarResult,
) -> i32 {
    if check_ptr_aligned_nonnull(out_result as *const NlarResult).is_err() {
        return NLAR_MALFORMED;
    }
    let out_range = (out_result as usize, size_of::<NlarResult>());

    if check_ptr_aligned_nonnull(request).is_err()
        || ranges_overlap(
            request as usize,
            size_of::<NlarReplaceRequest>(),
            out_range.0,
            out_range.1,
        )
    {
        return NLAR_MALFORMED;
    }
    let req = *request;
    if req.abi_version != NLAR_ABI_VERSION {
        if req.record_size as usize == size_of::<NlarReplaceRequest>()
            && (checked_slice_structural(
                req.object_layer_indices_ptr,
                req.object_layer_index_count,
                out_range,
            )
            .is_err()
                || (req.source_token == 0
                    && checked_slice_structural(req.layers_ptr, req.layer_count, out_range)
                        .is_err()))
        {
            return NLAR_MALFORMED;
        }
        write_nlar_result(
            out_result,
            make_result(NLAR_VERSION_MISMATCH, NLAR_ERR_NONE, 0, 0),
        );
        return NLAR_VERSION_MISMATCH;
    }
    if req.record_size as usize != size_of::<NlarReplaceRequest>()
        || req.flags != 0
        || req.reserved != 0
    {
        return NLAR_MALFORMED;
    }

    struct SourceLeaseGuard(Option<u64>);
    impl Drop for SourceLeaseGuard {
        fn drop(&mut self) {
            if let Some(tok) = self.0.take() {
                let _ = with_registry(|reg| {
                    let (closing, entry) = reg.find_entry_mut(tok)?;
                    if entry.active_leases > 0 {
                        entry.active_leases -= 1;
                        if closing && entry.active_leases == 0 {
                            entry.cancelled = true;
                        }
                    }
                    Ok(())
                });
            }
        }
    }

    if req.source_token != 0 {
        if !req.layers_ptr.is_null()
            || req.layer_count != 0
            || req.slot_limit != 0
            || req.current_layer_id != NIL_UUID
        {
            return NLAR_MALFORMED;
        }
        let obj_indices = match checked_slice(
            req.object_layer_indices_ptr,
            req.object_layer_index_count,
            NLAR_MAX_OBJECTS,
            out_range,
        ) {
            Ok(s) => s,
            Err(AbiCheckErr::Write(s)) if s != NLAR_MALFORMED => {
                write_nlar_result(out_result, make_result(s, NLAR_ERR_NONE, 0, 0));
                return s;
            }
            Err(AbiCheckErr::Write(s) | AbiCheckErr::NoWrite(s)) => return s,
        };
        let res = with_registry(|reg| {
            let (target_store_slot, expected_gen) = match store_slot_req {
                None => (0, None),
                Some(st) => {
                    let (slot, store) = reg.store_mut_by_token(st)?;
                    if store.closing {
                        return Err(NLAR_CLOSED);
                    }
                    (slot, Some(store.generation))
                }
            };
            let (src_store_slot, _entry_slot, src_closing, entry) =
                reg.find_entry(req.source_token)?;
            if src_store_slot != target_store_slot {
                return Err(NLAR_STALE);
            }
            if src_closing {
                return Err(NLAR_CLOSED);
            }
            if entry.cancelled {
                return Err(NLAR_CANCELLED);
            }
            if entry.kind != NLAR_RESULT_SNAPSHOT {
                return Err(NLAR_MALFORMED);
            }
            let src_payload = entry.payload.clone();
            let (_closing, entry_mut) = reg.find_entry_mut(req.source_token)?;
            entry_mut.active_leases = entry_mut.active_leases.checked_add(1).ok_or(NLAR_LIMIT)?;
            Ok((target_store_slot, expected_gen, src_payload))
        });

        let (target_store_slot, expected_gen, src_payload) = match res {
            Ok(v) => v,
            Err(status) => {
                if status != NLAR_MALFORMED {
                    write_nlar_result(out_result, make_result(status, NLAR_ERR_NONE, 0, 0));
                }
                return status;
            }
        };
        let _source_lease = SourceLeaseGuard(Some(req.source_token));

        let decoded = match decode_payload(&src_payload) {
            Ok(d) => d,
            Err(err) => {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
                return err.status;
            }
        };
        let validated = match validate_layer_table(
            decoded.snapshot.current_layer_id,
            decoded.snapshot.slot_limit,
            decoded.snapshot.layers,
            obj_indices,
        ) {
            Ok(s) => s,
            Err(err) => {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
                return err.status;
            }
        };
        let payload = match encode_payload(NLAR_RESULT_REPLACE, &validated) {
            Ok(p) => p,
            Err(err) => {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
                return err.status;
            }
        };
        let required_bytes = payload.len();
        match with_registry(|reg| {
            reg.insert_entry(
                target_store_slot,
                expected_gen,
                NLAR_RESULT_REPLACE,
                payload,
            )
        }) {
            Ok(token) => {
                write_nlar_result(
                    out_result,
                    make_result(NLAR_OK, NLAR_ERR_NONE, token, required_bytes),
                );
                NLAR_OK
            }
            Err(status) => {
                write_nlar_result(out_result, make_result(status, NLAR_ERR_NONE, 0, 0));
                status
            }
        }
    } else {
        let raw_layers = match checked_slice_structural(req.layers_ptr, req.layer_count, out_range)
        {
            Ok(s) => s,
            Err(AbiCheckErr::Write(s)) if s != NLAR_MALFORMED => {
                write_nlar_result(out_result, make_result(s, NLAR_ERR_NONE, 0, 0));
                return s;
            }
            Err(AbiCheckErr::Write(s) | AbiCheckErr::NoWrite(s)) => return s,
        };
        let obj_indices = match checked_slice_structural(
            req.object_layer_indices_ptr,
            req.object_layer_index_count,
            out_range,
        ) {
            Ok(s) => s,
            Err(AbiCheckErr::Write(s)) if s != NLAR_MALFORMED => {
                write_nlar_result(out_result, make_result(s, NLAR_ERR_NONE, 0, 0));
                return s;
            }
            Err(AbiCheckErr::Write(s) | AbiCheckErr::NoWrite(s)) => return s,
        };
        if let Err((do_write, err)) = check_raw_layers_structural(raw_layers, out_range) {
            if do_write {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
            }
            return err.status;
        }
        if raw_layers.len() > NLAR_MAX_LAYERS || obj_indices.len() > NLAR_MAX_OBJECTS {
            write_nlar_result(out_result, make_result(NLAR_LIMIT, NLAR_ERR_NONE, 0, 0));
            return NLAR_LIMIT;
        }
        let entries = match extract_entries_from_raw(raw_layers, out_range) {
            Ok(e) => e,
            Err((do_write, err)) => {
                if do_write {
                    write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
                }
                return err.status;
            }
        };
        let validated = match validate_layer_table(
            req.current_layer_id,
            req.slot_limit,
            entries,
            obj_indices,
        ) {
            Ok(s) => s,
            Err(err) => {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
                return err.status;
            }
        };
        let payload = match encode_payload(NLAR_RESULT_REPLACE, &validated) {
            Ok(p) => p,
            Err(err) => {
                write_nlar_result(out_result, make_result(err.status, err.error_code, 0, 0));
                return err.status;
            }
        };
        let required_bytes = payload.len();
        let insert_res = with_registry(|reg| {
            let (store_slot, expected_gen) = match store_slot_req {
                None => (0, None),
                Some(st) => {
                    let (slot, store) = reg.store_mut_by_token(st)?;
                    (slot, Some(store.generation))
                }
            };
            reg.insert_entry(store_slot, expected_gen, NLAR_RESULT_REPLACE, payload)
        });
        match insert_res {
            Ok(token) => {
                write_nlar_result(
                    out_result,
                    make_result(NLAR_OK, NLAR_ERR_NONE, token, required_bytes),
                );
                NLAR_OK
            }
            Err(status) => {
                write_nlar_result(out_result, make_result(status, NLAR_ERR_NONE, 0, 0));
                status
            }
        }
    }
}

unsafe fn run_read_impl(
    token: u64,
    output: *mut u8,
    capacity: usize,
    out_result: *mut NlarReadResult,
) -> i32 {
    if check_ptr_aligned_nonnull(out_result as *const NlarReadResult).is_err() {
        return NLAR_MALFORMED;
    }
    let out_res_range = (out_result as usize, size_of::<NlarReadResult>());

    if capacity > 0
        && !output.is_null()
        && ((output as usize).checked_add(capacity).is_none()
            || ranges_overlap(output as usize, capacity, out_res_range.0, out_res_range.1))
    {
        return NLAR_MALFORMED;
    }

    if capacity > NLAR_MAX_OUTPUT_CAPACITY || (capacity > 0 && output.is_null()) {
        return NLAR_MALFORMED;
    }

    // Copy payload out only when capacity fits, under lock, with zero callbacks.
    enum ReadOutcome {
        Copied { kind: u32, required: usize },
        NeedCapacity { kind: u32, required: usize },
    }

    let res = with_registry(|reg| {
        let (_store_slot, _entry_slot, _closing, entry) = reg.find_entry(token)?;
        if entry.cancelled {
            return Err(NLAR_CANCELLED);
        }
        let required = entry.payload.len();
        if capacity < required {
            return Ok(ReadOutcome::NeedCapacity {
                kind: entry.kind,
                required,
            });
        }
        if required > 0 {
            // SAFETY: capacity >= required > 0, output validated non-null and non-overlapping.
            std::ptr::copy_nonoverlapping(entry.payload.as_ptr(), output, required);
        }
        Ok(ReadOutcome::Copied {
            kind: entry.kind,
            required,
        })
    });

    match res {
        Ok(ReadOutcome::Copied { kind, required }) => {
            *out_result = make_read_result(NLAR_OK, kind, required, required);
            NLAR_OK
        }
        Ok(ReadOutcome::NeedCapacity { kind, required }) => {
            *out_result = make_read_result(NLAR_CAPACITY, kind, required, 0);
            NLAR_CAPACITY
        }
        Err(status) => {
            *out_result = make_read_result(status, 0, 0, 0);
            status
        }
    }
}

fn guarded_status(body: impl FnOnce() -> i32) -> i32 {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(status) => status,
        Err(_) => NLAR_FAILED,
    }
}

// ------------------------------------------------------------------ C ABI Exports

/// Validate and store an immutable layer table snapshot in the default process store.
///
/// # Safety
/// `request` and `out_result` must be valid, aligned, non-overlapping descriptors;
/// pointed-to input spans are borrowed for the duration of this call only.
#[no_mangle]
pub unsafe extern "C" fn narwhal_layer_archive_snapshot_v1(
    request: *const NlarSnapshotRequest,
    out_result: *mut NlarResult,
) -> i32 {
    guarded_status(|| run_snapshot_impl(None, request, out_result))
}

/// Validate a layer table replacement against active hierarchy, current layer,
/// slot gaps, and target object layer indices, storing an immutable replacement plan
/// in the default process store only after full validation passes.
///
/// # Safety
/// As for `narwhal_layer_archive_snapshot_v1`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_layer_archive_replace_v1(
    request: *const NlarReplaceRequest,
    out_result: *mut NlarResult,
) -> i32 {
    guarded_status(|| run_replace_impl(None, request, out_result))
}

/// Read an immutable snapshot or replacement payload into caller `output`.
/// On `NLAR_CAPACITY`, writes `required_bytes` and `written_bytes = 0` in `out_result`
/// and leaves `output` bytes completely untouched.
///
/// # Safety
/// `out_result` must be valid and writable; `output` must be writable for `capacity`
/// bytes when `capacity > 0` and must not alias `out_result`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_layer_archive_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
    out_result: *mut NlarReadResult,
) -> i32 {
    guarded_status(|| run_read_impl(token, output, capacity, out_result))
}

/// Release a token returned by snapshot or replace. Returns `NLAR_BUSY` if an
/// active lease is held (never frees on `NLAR_BUSY`), `NLAR_STALE` if unknown or
/// already released.
#[no_mangle]
pub extern "C" fn narwhal_layer_archive_release_v1(token: u64) -> i32 {
    guarded_status(|| {
        match with_registry(|reg| {
            let (store_slot, entry_slot, gen_id) = decode_token_parts(token).ok_or(NLAR_STALE)?;
            let freed_bytes = {
                let store = reg
                    .stores
                    .get_mut(store_slot)
                    .and_then(Option::as_mut)
                    .ok_or(NLAR_STALE)?;
                let slot = store.entries.get_mut(entry_slot).ok_or(NLAR_STALE)?;
                let entry = slot
                    .as_ref()
                    .filter(|e| e.generation == gen_id)
                    .ok_or(NLAR_STALE)?;
                if entry.active_leases > 0 {
                    return Err(NLAR_BUSY);
                }
                let bytes = entry.retained_bytes;
                *slot = None;
                bytes
            };
            reg.retained_bytes = reg.retained_bytes.saturating_sub(freed_bytes);
            Ok(())
        }) {
            Ok(()) => NLAR_OK,
            Err(status) => status,
        }
    })
}

/// Open an isolated, close-and-drain capable layer archive store.
///
/// # Safety
/// `out_store` must be valid, aligned, and writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_layer_archive_store_open_v1(out_store: *mut u64) -> i32 {
    guarded_status(|| {
        if check_ptr_aligned_nonnull(out_store as *const u64).is_err() {
            return NLAR_MALFORMED;
        }
        match with_registry(|reg| {
            reg.ensure_default_store()?;
            let Some(gen_id) = reg.alloc_store_gen() else {
                return Err(NLAR_LIMIT);
            };
            let pos = reg
                .stores
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, s)| s.is_none())
                .map(|(idx, _)| idx)
                .unwrap_or(reg.stores.len());
            if pos > MAX_STORES {
                return Err(NLAR_LIMIT);
            }
            let store = Store {
                generation: gen_id,
                closing: false,
                entries: Vec::new(),
            };
            if pos == reg.stores.len() {
                reg.stores.push(Some(store));
            } else if let Some(slot) = reg.stores.get_mut(pos) {
                *slot = Some(store);
            } else {
                return Err(NLAR_FAILED);
            }
            Ok(encode_store_token(pos, gen_id))
        }) {
            Ok(store_token) => {
                *out_store = store_token;
                NLAR_OK
            }
            Err(status) => status,
        }
    })
}

/// Close an isolated store: rejects new acquisitions (`NLAR_CLOSED`), cancels
/// unleased pending tokens (`NLAR_CANCELLED`), returns `NLAR_BUSY` while any
/// active lease remains (retaining the closing store), and frees all store
/// resources once leases drain to zero (`NLAR_OK`).
#[no_mangle]
pub extern "C" fn narwhal_layer_archive_store_close_v1(store: u64) -> i32 {
    guarded_status(|| {
        match with_registry(|reg| {
            let freed_bytes = {
                let (slot_idx, st) = reg.store_mut_by_token(store)?;
                st.closing = true;
                let mut has_active_leases = false;
                let mut store_bytes: usize = 0;
                for entry in st.entries.iter_mut().flatten() {
                    store_bytes = store_bytes.saturating_add(entry.retained_bytes);
                    if entry.active_leases > 0 {
                        has_active_leases = true;
                    } else {
                        entry.cancelled = true;
                    }
                }
                if has_active_leases {
                    return Err(NLAR_BUSY);
                }
                if let Some(slot) = reg.stores.get_mut(slot_idx) {
                    *slot = None;
                }
                store_bytes
            };
            reg.retained_bytes = reg.retained_bytes.saturating_sub(freed_bytes);
            Ok(())
        }) {
            Ok(()) => NLAR_OK,
            Err(status) => status,
        }
    })
}

/// Store-scoped variant of `narwhal_layer_archive_snapshot_v1`.
///
/// # Safety
/// As for `narwhal_layer_archive_snapshot_v1`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_layer_archive_store_snapshot_v1(
    store: u64,
    request: *const NlarSnapshotRequest,
    out_result: *mut NlarResult,
) -> i32 {
    guarded_status(|| run_snapshot_impl(Some(store), request, out_result))
}

/// Store-scoped variant of `narwhal_layer_archive_replace_v1`.
///
/// # Safety
/// As for `narwhal_layer_archive_replace_v1`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_layer_archive_store_replace_v1(
    store: u64,
    request: *const NlarReplaceRequest,
    out_result: *mut NlarResult,
) -> i32 {
    guarded_status(|| run_replace_impl(Some(store), request, out_result))
}

/// Acquire an active read/work lease on `token`, preventing release or store drain
/// (`NLAR_BUSY`) until released via `narwhal_layer_archive_release_lease_v1`.
#[no_mangle]
pub extern "C" fn narwhal_layer_archive_acquire_lease_v1(token: u64) -> i32 {
    guarded_status(|| {
        match with_registry(|reg| {
            let (closing, entry) = reg.find_entry_mut(token)?;
            if closing {
                return Err(NLAR_CLOSED);
            }
            if entry.cancelled {
                return Err(NLAR_CANCELLED);
            }
            entry.active_leases = entry.active_leases.checked_add(1).ok_or(NLAR_LIMIT)?;
            Ok(())
        }) {
            Ok(()) => NLAR_OK,
            Err(status) => status,
        }
    })
}

/// Release an active lease on `token` acquired via `narwhal_layer_archive_acquire_lease_v1`.
#[no_mangle]
pub extern "C" fn narwhal_layer_archive_release_lease_v1(token: u64) -> i32 {
    guarded_status(|| {
        match with_registry(|reg| {
            let (closing, entry) = reg.find_entry_mut(token)?;
            if entry.active_leases == 0 {
                return Err(NLAR_MALFORMED);
            }
            entry.active_leases -= 1;
            if closing && entry.active_leases == 0 {
                entry.cancelled = true;
            }
            Ok(())
        }) {
            Ok(()) => NLAR_OK,
            Err(status) => status,
        }
    })
}

/// Cancel an unleased token (`NLAR_OK`, idempotent). If a lease is active, returns
/// `NLAR_BUSY` without cancelling.
#[no_mangle]
pub extern "C" fn narwhal_layer_archive_cancel_v1(token: u64) -> i32 {
    guarded_status(|| {
        match with_registry(|reg| {
            let (_closing, entry) = reg.find_entry_mut(token)?;
            if entry.active_leases > 0 {
                return Err(NLAR_BUSY);
            }
            entry.cancelled = true;
            Ok(())
        }) {
            Ok(()) => NLAR_OK,
            Err(status) => status,
        }
    })
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn registry_enforces_retained_bytes_budget_and_closing_precedence() {
        let mut reg = Registry::new();
        let entry_overhead = size_of::<TokenEntry>();
        let payload_len = (NLAR_MAX_RETAINED_BYTES / 2) - entry_overhead;
        let payload = vec![0u8; payload_len]; // Exact 256 MiB retained per entry (struct + vec cap)

        let tok1 = reg
            .insert_entry(0, None, NLAR_RESULT_SNAPSHOT, payload.clone())
            .expect("first 256 MiB entry fits under 512 MiB limit");
        let tok2 = reg
            .insert_entry(0, None, NLAR_RESULT_SNAPSHOT, payload.clone())
            .expect("second 256 MiB entry reaches exact 512 MiB limit");
        let over = reg.insert_entry(0, None, NLAR_RESULT_SNAPSHOT, payload.clone());
        assert_eq!(over, Err(NLAR_LIMIT));
        assert_eq!(reg.retained_bytes, NLAR_MAX_RETAINED_BYTES);

        // A closing store MUST reject with NLAR_CLOSED before budget admission.
        reg.stores[0].as_mut().expect("store").closing = true;
        let closed = reg.insert_entry(0, None, NLAR_RESULT_SNAPSHOT, payload);
        assert_eq!(closed, Err(NLAR_CLOSED));
        reg.stores[0].as_mut().expect("store").closing = false;

        // Simulated busy entry retains its reservation until freed.
        let (_, e1) = reg.find_entry_mut(tok1).expect("entry exists");
        e1.active_leases = 1;
        assert_eq!(reg.retained_bytes, NLAR_MAX_RETAINED_BYTES);

        let (_, e1_rel) = reg.find_entry_mut(tok1).expect("entry exists");
        e1_rel.active_leases = 0;
        let freed = {
            let (s, e, g) = decode_token_parts(tok1).expect("valid token");
            let slot = &mut reg.stores[s].as_mut().expect("store").entries[e];
            let entry = slot.as_ref().filter(|x| x.generation == g).expect("gen");
            let b = entry.retained_bytes;
            *slot = None;
            b
        };
        reg.retained_bytes -= freed;
        assert_eq!(reg.retained_bytes, NLAR_MAX_RETAINED_BYTES / 2);

        let freed2 = {
            let (s, e, g) = decode_token_parts(tok2).expect("valid token");
            let slot = &mut reg.stores[s].as_mut().expect("store").entries[e];
            let entry = slot.as_ref().filter(|x| x.generation == g).expect("gen");
            let b = entry.retained_bytes;
            *slot = None;
            b
        };
        reg.retained_bytes -= freed2;
        assert_eq!(reg.retained_bytes, 0);
    }
}
