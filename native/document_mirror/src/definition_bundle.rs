// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact block-definition/member closure bundles behind C ABI v1 (#670, OURS policy).
//!
//! Pure-Rust admission, graph closure, cycle detection, topological ordering,
//! generation-tagged token/lease lifecycle, and immutable C v1 record encoding/decoding.
//! All openNURBS SDK object operations live in `definition_bundle.cpp`.

use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, OnceLock};

pub const ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const STALE: i32 = 2;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 4;
pub const MISSING_MEMBER: i32 = 5;
pub const CYCLE: i32 = 6;
pub const CORRUPT: i32 = 7;
pub const BUSY: i32 = 8;
pub const CLOSED: i32 = 9;
pub const CANCELLED: i32 = 10;
pub const PANIC: i32 = 11;
pub const POISONED: i32 = 12;

pub const KIND_HEADER: u32 = 1;
pub const KIND_DEFINITION: u32 = 2;
pub const KIND_MEMBER: u32 = 3;
pub const KIND_INSTANCE: u32 = 4;
pub const KIND_REMOVE: u32 = 5;
pub const KIND_REPLACE_HEADER: u32 = 10;

pub const OBJ_FLAG_INSTANCE_REF: u32 = 1;
pub const REPLACE_FLAG_ALL: u32 = 1;

pub const REMOVE_TARGET_OBJECT: u32 = 1;
pub const REMOVE_TARGET_DEFINITION: u32 = 2;

pub const BUNDLE_HEADER_SIZE: usize = 88;
pub const REPLACE_HEADER_SIZE: usize = 96;
pub const DEFINITION_PREFIX_SIZE: usize = 64;
pub const OBJECT_PREFIX_SIZE: usize = 208;
pub const REMOVE_RECORD_SIZE: usize = 32;

// OURS: bounded admission limits for offline definition/member closure bundles.
const MAX_BUNDLES: usize = 1024;
const MAX_DEFINITIONS: u64 = 65_536;
const MAX_OBJECTS: u64 = 262_144;
const MAX_MEMBERS_PER_DEF: u64 = 65_536;
const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_NAME_BYTES: u64 = 64 * 1024;
const MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXISTING_ID_BYTES: u64 = 16 * 1024 * 1024;

const OBJECT_MODE_LOCKED: u32 = 2;
const OBJECT_MODE_IDEF: u32 = 3;

pub type Uuid = [u8; 16];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DefinitionInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub id: Uuid,
    pub index: i32,
    pub flags: u32,
    pub name: *const u8,
    pub name_len: u64,
    pub member_ids: *const u8,
    pub member_count: u64,
    pub member_byte_len: u64,
    pub archive: *const u8,
    pub archive_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObjectInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub id: Uuid,
    pub ref_def_id: Uuid,
    pub index: i32,
    pub layer_index: i32,
    pub mode: u32,
    pub flags: u32,
    pub xform: [f64; 16],
    pub geometry: *const u8,
    pub geometry_len: u64,
    pub attributes: *const u8,
    pub attributes_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ExtractRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub definitions: *const DefinitionInputV1,
    pub definition_count: u64,
    pub members: *const ObjectInputV1,
    pub member_count: u64,
    pub instances: *const ObjectInputV1,
    pub instance_count: u64,
    pub root_def_ids: *const u8,
    pub root_def_count: u64,
    pub root_def_byte_len: u64,
    pub error_out: *mut u8,
    pub error_capacity: u64,
    pub error_len: *mut u64,
    pub offending_id: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplaceRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub bundle_token: u64,
    pub bundle_bytes: *const u8,
    pub bundle_len: u64,
    pub existing_def_ids: *const u8,
    pub existing_def_count: u64,
    pub existing_def_byte_len: u64,
    pub existing_obj_ids: *const u8,
    pub existing_obj_count: u64,
    pub existing_obj_byte_len: u64,
    pub error_out: *mut u8,
    pub error_capacity: u64,
    pub error_len: *mut u64,
    pub offending_id: *mut u8,
}

const DEF_INPUT_SIZE: u32 = std::mem::size_of::<DefinitionInputV1>() as u32;
const OBJ_INPUT_SIZE: u32 = std::mem::size_of::<ObjectInputV1>() as u32;
const EXTRACT_REQ_SIZE: u32 = std::mem::size_of::<ExtractRequestV1>() as u32;
const REPLACE_REQ_SIZE: u32 = std::mem::size_of::<ReplaceRequestV1>() as u32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lifecycle {
    Active,
    Cancelled,
    Closing,
}

struct BundleEntry {
    generation: u32,
    lifecycle: Lifecycle,
    active_leases: usize,
    in_flight_reads: usize,
    bytes: Arc<[u8]>,
}

struct LeaseEntry {
    bundle_token: u64,
}

struct BundleStore {
    next_generation: u32,
    slots: Vec<Option<BundleEntry>>,
    next_lease_token: u64,
    leases: HashMap<u64, LeaseEntry>,
}

static STORE: OnceLock<Mutex<BundleStore>> = OnceLock::new();

fn store() -> Result<std::sync::MutexGuard<'static, BundleStore>, i32> {
    STORE
        .get_or_init(|| {
            Mutex::new(BundleStore {
                next_generation: 1,
                slots: Vec::new(),
                next_lease_token: 1,
                leases: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

impl BundleStore {
    fn decode_token(token: u64) -> Option<(u32, usize)> {
        if token == 0 {
            return None;
        }
        let slot_one = (token & 0xFFFF_FFFF) as usize;
        let gen_part = (token >> 32) as u32;
        if slot_one == 0 || gen_part == 0 {
            return None;
        }
        Some((gen_part, slot_one - 1))
    }

    fn get_mut(&mut self, token: u64) -> Result<&mut BundleEntry, i32> {
        let Some((gen_part, idx)) = Self::decode_token(token) else {
            return Err(ABSENT);
        };
        let Some(slot) = self.slots.get_mut(idx) else {
            return Err(ABSENT);
        };
        let Some(entry) = slot.as_mut() else {
            return Err(ABSENT);
        };
        if entry.generation != gen_part {
            return Err(STALE);
        }
        Ok(entry)
    }

    fn get(&self, token: u64) -> Result<&BundleEntry, i32> {
        let Some((gen_part, idx)) = Self::decode_token(token) else {
            return Err(ABSENT);
        };
        let Some(slot) = self.slots.get(idx) else {
            return Err(ABSENT);
        };
        let Some(entry) = slot.as_ref() else {
            return Err(ABSENT);
        };
        if entry.generation != gen_part {
            return Err(STALE);
        }
        Ok(entry)
    }

    fn reserve_token(&mut self) -> Result<(u64, u32, usize), i32> {
        let slot_idx = if let Some(idx) = self.slots.iter().position(Option::is_none) {
            idx
        } else if self.slots.len() < MAX_BUNDLES {
            self.slots.len()
        } else {
            return Err(LIMIT);
        };
        let generation = self.next_generation;
        if generation == u32::MAX {
            return Err(LIMIT);
        }
        let token = (u64::from(generation) << 32) | ((slot_idx + 1) as u64);
        Ok((token, generation, slot_idx))
    }

    fn commit(&mut self, generation: u32, slot_idx: usize, bytes: Vec<u8>) -> Result<(), i32> {
        self.next_generation = generation.checked_add(1).ok_or(LIMIT)?;
        let entry = BundleEntry {
            generation,
            lifecycle: Lifecycle::Active,
            active_leases: 0,
            in_flight_reads: 0,
            bytes: Arc::from(bytes),
        };
        if slot_idx == self.slots.len() {
            self.slots.push(Some(entry));
        } else if let Some(slot) = self.slots.get_mut(slot_idx) {
            *slot = Some(entry);
        } else {
            return Err(LIMIT);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Refusal {
    status: i32,
    offending_id: Option<Uuid>,
    message: String,
    write_diagnostics: bool,
}

impl Refusal {
    fn silent(status: i32) -> Self {
        Self {
            status,
            offending_id: None,
            message: String::new(),
            write_diagnostics: false,
        }
    }

    fn new(status: i32, message: impl Into<String>) -> Self {
        Self {
            status,
            offending_id: None,
            message: message.into(),
            write_diagnostics: true,
        }
    }

    fn with_id(status: i32, id: Uuid, message: impl Into<String>) -> Self {
        Self {
            status,
            offending_id: Some(id),
            message: message.into(),
            write_diagnostics: true,
        }
    }
}

#[derive(Clone)]
struct DefData {
    id: Uuid,
    index: i32,
    name: Vec<u8>,
    member_ids: Vec<Uuid>,
    archive: Vec<u8>,
}

#[derive(Clone)]
struct ObjData {
    id: Uuid,
    ref_def_id: Uuid,
    index: i32,
    layer_index: i32,
    mode: u32,
    flags: u32,
    xform: [f64; 16],
    geometry: Vec<u8>,
    attributes: Vec<u8>,
}

impl ObjData {
    fn is_instance_ref(&self) -> bool {
        (self.flags & OBJ_FLAG_INSTANCE_REF) != 0
    }
}

struct AdmittedBundle {
    definitions: Vec<DefData>,
    members: Vec<ObjData>,
    instances: Vec<ObjData>,
}

fn fmt_uuid(id: &Uuid) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(36);
    for (idx, &byte) in id.iter().enumerate() {
        if matches!(idx, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let (Some(&h), Some(&l)) = (HEX.get(hi), HEX.get(lo)) {
            out.push(char::from(h));
            out.push(char::from(l));
        }
    }
    out
}

fn is_nil(id: &Uuid) -> bool {
    *id == [0u8; 16]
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

fn mut_span_is_valid<T>(pointer: *mut T, count: usize) -> bool {
    span_is_valid(pointer.cast_const(), count)
}

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    len: usize,
}

impl Span {
    fn from_ptr<T>(ptr: *const T, count: usize) -> Result<Self, i32> {
        if !span_is_valid(ptr, count) {
            return Err(INVALID);
        }
        let bytes = count.checked_mul(std::mem::size_of::<T>()).ok_or(LIMIT)?;
        Ok(Self {
            start: if count == 0 { 0 } else { ptr as usize },
            len: bytes,
        })
    }

    fn from_mut<T>(ptr: *mut T, count: usize) -> Result<Self, i32> {
        Self::from_ptr(ptr.cast_const(), count)
    }

    fn overlaps(self, other: Self) -> bool {
        self.len != 0
            && other.len != 0
            && self.start < other.start.saturating_add(other.len)
            && other.start < self.start.saturating_add(self.len)
    }
}

struct OutputTargets {
    token: Span,
    error_out: Span,
    error_len: Span,
    offending_id: Span,
    error_ptr: *mut u8,
    error_cap: usize,
    error_len_ptr: *mut u64,
    offending_ptr: *mut u8,
}

impl OutputTargets {
    fn new(
        token_ptr: *mut u64,
        error_ptr: *mut u8,
        error_cap_u64: u64,
        error_len_ptr: *mut u64,
        offending_ptr: *mut u8,
    ) -> Result<Self, i32> {
        if token_ptr.is_null() {
            return Err(INVALID);
        }
        let token = Span::from_mut(token_ptr, 1)?;
        let error_cap = usize::try_from(error_cap_u64).map_err(|_| LIMIT)?;
        if error_cap > isize::MAX as usize {
            return Err(LIMIT);
        }
        if error_ptr.is_null() && error_cap != 0 {
            return Err(INVALID);
        }
        let error_out = Span::from_mut(error_ptr, error_cap)?;
        let error_len = if error_len_ptr.is_null() {
            Span { start: 0, len: 0 }
        } else {
            Span::from_mut(error_len_ptr, 1)?
        };
        let offending_id = if offending_ptr.is_null() {
            Span { start: 0, len: 0 }
        } else {
            Span::from_mut(offending_ptr, 16)?
        };
        let all = [token, error_out, error_len, offending_id];
        for (i, a) in all.iter().enumerate() {
            for b in all.iter().skip(i + 1) {
                if a.overlaps(*b) {
                    return Err(INVALID);
                }
            }
        }
        Ok(Self {
            token,
            error_out,
            error_len,
            offending_id,
            error_ptr,
            error_cap,
            error_len_ptr,
            offending_ptr,
        })
    }

    fn reject_overlap(&self, input: Span) -> Result<(), i32> {
        if self.token.overlaps(input)
            || self.error_out.overlaps(input)
            || self.error_len.overlaps(input)
            || self.offending_id.overlaps(input)
        {
            return Err(INVALID);
        }
        Ok(())
    }

    fn write_refusal(&self, refusal: &Refusal) {
        if let (false, Some(id)) = (self.offending_ptr.is_null(), refusal.offending_id) {
            // SAFETY: validated non-null, non-overlapping 16 writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(id.as_ptr(), self.offending_ptr, 16);
            }
        }
        let bytes = refusal.message.as_bytes();
        if !self.error_len_ptr.is_null() {
            // SAFETY: validated non-null, aligned, non-overlapping writable u64.
            unsafe {
                *self.error_len_ptr = bytes.len() as u64;
            }
        }
        if !self.error_ptr.is_null() && self.error_cap >= bytes.len() && !bytes.is_empty() {
            // SAFETY: validated writable output with sufficient capacity and no aliasing.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.error_ptr, bytes.len());
            }
        }
    }
}

fn checked_count_bytes(count: u64, byte_len: u64, elem_size: u64, max: u64) -> Result<usize, i32> {
    if count > max {
        return Err(LIMIT);
    }
    let expected = count.checked_mul(elem_size).ok_or(LIMIT)?;
    if expected != byte_len {
        return Err(INVALID);
    }
    usize::try_from(count).map_err(|_| LIMIT)
}

fn charge_budget(used: &mut u64, add: u64, limit: u64) -> Result<(), i32> {
    let next = used.checked_add(add).ok_or(LIMIT)?;
    if next > limit {
        return Err(LIMIT);
    }
    *used = next;
    Ok(())
}

fn raw_span_overlaps(ptr: *const u8, byte_len: u64, outputs: &OutputTargets) -> bool {
    if ptr.is_null() || byte_len == 0 {
        return false;
    }
    let start = ptr as usize as u128;
    let end = start.saturating_add(u128::from(byte_len));
    let out_spans = [
        outputs.token,
        outputs.error_out,
        outputs.error_len,
        outputs.offending_id,
    ];
    for out in out_spans {
        if out.len == 0 {
            continue;
        }
        let os = out.start as u128;
        let oe = os.saturating_add(out.len as u128);
        if start < oe && os < end {
            return true;
        }
    }
    false
}

unsafe fn check_byte_span_overlap(
    ptr: *const u8,
    len_u64: u64,
    outputs: &OutputTargets,
) -> Result<(), Refusal> {
    if raw_span_overlaps(ptr, len_u64, outputs) {
        return Err(Refusal::silent(INVALID));
    }
    Ok(())
}

unsafe fn check_uuid_span_overlap(
    ptr: *const u8,
    count_u64: u64,
    byte_len_u64: u64,
    outputs: &OutputTargets,
) -> Result<(), Refusal> {
    let check_len = byte_len_u64.max(count_u64.saturating_mul(16));
    if raw_span_overlaps(ptr, check_len, outputs) {
        return Err(Refusal::silent(INVALID));
    }
    Ok(())
}

unsafe fn copy_bytes_checked(
    ptr: *const u8,
    len_u64: u64,
    max: u64,
    outputs: &OutputTargets,
    budget: Option<(&mut u64, u64)>,
) -> Result<Vec<u8>, Refusal> {
    if raw_span_overlaps(ptr, len_u64, outputs) {
        return Err(Refusal::silent(INVALID));
    }
    if len_u64 > max {
        return Err(Refusal::new(LIMIT, "byte span exceeds limit"));
    }
    let len = usize::try_from(len_u64).map_err(|_| Refusal::new(LIMIT, "byte length overflow"))?;
    let span = Span::from_ptr(ptr, len).map_err(|s| Refusal::new(s, "invalid byte span"))?;
    outputs.reject_overlap(span).map_err(Refusal::silent)?;
    if let Some((used, limit)) = budget {
        charge_budget(used, len_u64, limit)
            .map_err(|s| Refusal::new(s, "input payload exceeds aggregate byte limit"))?;
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: caller contract; `span_is_valid` and non-overlap verified above.
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec())
}

unsafe fn copy_uuids_checked(
    ptr: *const u8,
    count_u64: u64,
    byte_len_u64: u64,
    max: u64,
    outputs: &OutputTargets,
    allow_duplicates: bool,
    budget: Option<(&mut u64, u64)>,
) -> Result<Vec<Uuid>, Refusal> {
    let check_len = byte_len_u64.max(count_u64.saturating_mul(16));
    if raw_span_overlaps(ptr, check_len, outputs) {
        return Err(Refusal::silent(INVALID));
    }
    let count = checked_count_bytes(count_u64, byte_len_u64, 16, max)
        .map_err(|s| Refusal::new(s, "invalid UUID array count or byte length"))?;
    let bytes = usize::try_from(byte_len_u64)
        .map_err(|_| Refusal::new(LIMIT, "UUID array byte length overflow"))?;
    let span =
        Span::from_ptr(ptr, bytes).map_err(|s| Refusal::new(s, "invalid UUID array span"))?;
    outputs.reject_overlap(span).map_err(Refusal::silent)?;
    if let Some((used, limit)) = budget {
        charge_budget(used, byte_len_u64, limit)
            .map_err(|s| Refusal::new(s, "input payload exceeds aggregate byte limit"))?;
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: validated span of `count * 16` readable bytes.
    let raw = unsafe { std::slice::from_raw_parts(ptr, bytes) };
    let mut out = Vec::with_capacity(count);
    let mut seen = HashSet::with_capacity(count);
    for chunk in raw.chunks_exact(16) {
        let id: Uuid = chunk
            .try_into()
            .map_err(|_| Refusal::new(INVALID, "invalid UUID slice"))?;
        if is_nil(&id) {
            return Err(Refusal::with_id(INVALID, id, "nil UUID is not allowed"));
        }
        if !allow_duplicates && !seen.insert(id) {
            return Err(Refusal::with_id(
                INVALID,
                id,
                format!("duplicate UUID {}", fmt_uuid(&id)),
            ));
        }
        out.push(id);
    }
    Ok(out)
}

unsafe fn preflight_object_spans(
    ptr: *const ObjectInputV1,
    count_u64: u64,
    outputs: &OutputTargets,
) -> Result<(), Refusal> {
    let raw_bytes = count_u64.saturating_mul(std::mem::size_of::<ObjectInputV1>() as u64);
    if raw_span_overlaps(ptr.cast::<u8>(), raw_bytes, outputs) {
        return Err(Refusal::silent(INVALID));
    }
    if count_u64 > MAX_OBJECTS {
        return Err(Refusal::silent(LIMIT));
    }
    let Ok(count) = usize::try_from(count_u64) else {
        return Err(Refusal::silent(LIMIT));
    };
    let Ok(span) = Span::from_ptr(ptr, count) else {
        return Ok(());
    };
    outputs.reject_overlap(span).map_err(Refusal::silent)?;
    for i in 0..count {
        let item_ptr = unsafe { ptr.add(i) };
        let (abi_ver, rec_size) = unsafe {
            (
                std::ptr::read_unaligned(item_ptr.cast::<u32>()),
                std::ptr::read_unaligned(item_ptr.cast::<u32>().add(1)),
            )
        };
        if abi_ver != ABI_VERSION || rec_size != OBJ_INPUT_SIZE {
            continue;
        }
        let item = unsafe { std::ptr::read(item_ptr) };
        unsafe {
            check_byte_span_overlap(item.geometry, item.geometry_len, outputs)?;
            check_byte_span_overlap(item.attributes, item.attributes_len, outputs)?;
        }
    }
    Ok(())
}

unsafe fn preflight_definition_spans(
    ptr: *const DefinitionInputV1,
    count_u64: u64,
    outputs: &OutputTargets,
) -> Result<(), Refusal> {
    let raw_bytes = count_u64.saturating_mul(std::mem::size_of::<DefinitionInputV1>() as u64);
    if raw_span_overlaps(ptr.cast::<u8>(), raw_bytes, outputs) {
        return Err(Refusal::silent(INVALID));
    }
    if count_u64 > MAX_DEFINITIONS {
        return Err(Refusal::silent(LIMIT));
    }
    let Ok(count) = usize::try_from(count_u64) else {
        return Err(Refusal::silent(LIMIT));
    };
    let Ok(span) = Span::from_ptr(ptr, count) else {
        return Ok(());
    };
    outputs.reject_overlap(span).map_err(Refusal::silent)?;
    for i in 0..count {
        let item_ptr = unsafe { ptr.add(i) };
        let (abi_ver, rec_size) = unsafe {
            (
                std::ptr::read_unaligned(item_ptr.cast::<u32>()),
                std::ptr::read_unaligned(item_ptr.cast::<u32>().add(1)),
            )
        };
        if abi_ver != ABI_VERSION || rec_size != DEF_INPUT_SIZE {
            continue;
        }
        let item = unsafe { std::ptr::read(item_ptr) };
        unsafe {
            check_byte_span_overlap(item.name, item.name_len, outputs)?;
            check_uuid_span_overlap(
                item.member_ids,
                item.member_count,
                item.member_byte_len,
                outputs,
            )?;
            check_byte_span_overlap(item.archive, item.archive_len, outputs)?;
        }
    }
    Ok(())
}

unsafe fn preflight_extract_overlaps(
    req: &ExtractRequestV1,
    outputs: &OutputTargets,
) -> Result<(), Refusal> {
    unsafe {
        preflight_definition_spans(req.definitions, req.definition_count, outputs)?;
        preflight_object_spans(req.members, req.member_count, outputs)?;
        preflight_object_spans(req.instances, req.instance_count, outputs)?;
        check_uuid_span_overlap(
            req.root_def_ids,
            req.root_def_count,
            req.root_def_byte_len,
            outputs,
        )?;
    }
    Ok(())
}

unsafe fn preflight_replace_overlaps(
    req: &ReplaceRequestV1,
    outputs: &OutputTargets,
) -> Result<(), Refusal> {
    unsafe {
        check_byte_span_overlap(req.bundle_bytes, req.bundle_len, outputs)?;
        check_uuid_span_overlap(
            req.existing_def_ids,
            req.existing_def_count,
            req.existing_def_byte_len,
            outputs,
        )?;
        check_uuid_span_overlap(
            req.existing_obj_ids,
            req.existing_obj_count,
            req.existing_obj_byte_len,
            outputs,
        )?;
    }
    Ok(())
}

unsafe fn read_object_inputs(
    ptr: *const ObjectInputV1,
    count_u64: u64,
    outputs: &OutputTargets,
    used_bytes: &mut u64,
    input_limit: u64,
) -> Result<Vec<ObjData>, Refusal> {
    if count_u64 > MAX_OBJECTS {
        return Err(Refusal::new(LIMIT, "object count exceeds limit"));
    }
    let count =
        usize::try_from(count_u64).map_err(|_| Refusal::new(LIMIT, "object count overflow"))?;
    let span = Span::from_ptr(ptr, count)
        .map_err(|s| Refusal::new(s, "invalid object input array span"))?;
    outputs.reject_overlap(span).map_err(Refusal::silent)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        // SAFETY: `span` validated for `count` aligned `ObjectInputV1` structs.
        let item_ptr = unsafe { ptr.add(i) };
        let (abi_ver, rec_size) = unsafe {
            (
                std::ptr::read_unaligned(item_ptr.cast::<u32>()),
                std::ptr::read_unaligned(item_ptr.cast::<u32>().add(1)),
            )
        };
        if abi_ver != ABI_VERSION || rec_size != OBJ_INPUT_SIZE {
            return Err(Refusal::new(
                INVALID,
                "invalid object input ABI version or record_size",
            ));
        }
        // SAFETY: non-null, aligned, accepted record_size.
        let item = unsafe { std::ptr::read(item_ptr) };
        let geometry = unsafe {
            copy_bytes_checked(
                item.geometry,
                item.geometry_len,
                MAX_ARCHIVE_BYTES,
                outputs,
                Some((used_bytes, input_limit)),
            )
        }
        .map_err(|mut r| {
            if r.offending_id.is_none() {
                r.offending_id = Some(item.id);
            }
            r
        })?;
        let attributes = unsafe {
            copy_bytes_checked(
                item.attributes,
                item.attributes_len,
                MAX_ARCHIVE_BYTES,
                outputs,
                Some((used_bytes, input_limit)),
            )
        }
        .map_err(|mut r| {
            if r.offending_id.is_none() {
                r.offending_id = Some(item.id);
            }
            r
        })?;
        out.push(ObjData {
            id: item.id,
            ref_def_id: item.ref_def_id,
            index: item.index,
            layer_index: item.layer_index,
            mode: item.mode,
            flags: item.flags,
            xform: item.xform,
            geometry,
            attributes,
        });
    }
    Ok(out)
}

unsafe fn read_definition_inputs(
    ptr: *const DefinitionInputV1,
    count_u64: u64,
    outputs: &OutputTargets,
    used_bytes: &mut u64,
    input_limit: u64,
) -> Result<Vec<DefData>, Refusal> {
    if count_u64 > MAX_DEFINITIONS {
        return Err(Refusal::new(LIMIT, "definition count exceeds limit"));
    }
    let count =
        usize::try_from(count_u64).map_err(|_| Refusal::new(LIMIT, "definition count overflow"))?;
    let span = Span::from_ptr(ptr, count)
        .map_err(|s| Refusal::new(s, "invalid definition input array span"))?;
    outputs.reject_overlap(span).map_err(Refusal::silent)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        // SAFETY: `span` validated for `count` aligned `DefinitionInputV1` structs.
        let item_ptr = unsafe { ptr.add(i) };
        let (abi_ver, rec_size) = unsafe {
            (
                std::ptr::read_unaligned(item_ptr.cast::<u32>()),
                std::ptr::read_unaligned(item_ptr.cast::<u32>().add(1)),
            )
        };
        if abi_ver != ABI_VERSION || rec_size != DEF_INPUT_SIZE {
            return Err(Refusal::new(
                INVALID,
                "invalid definition input ABI version or record_size",
            ));
        }
        // SAFETY: non-null, aligned, accepted record_size.
        let item = unsafe { std::ptr::read(item_ptr) };
        if item.flags != 0 {
            return Err(Refusal::with_id(
                INVALID,
                item.id,
                "unsupported definition input flags",
            ));
        }
        let name = unsafe {
            copy_bytes_checked(
                item.name,
                item.name_len,
                MAX_NAME_BYTES,
                outputs,
                Some((used_bytes, input_limit)),
            )
        }
        .map_err(|mut r| {
            if r.offending_id.is_none() {
                r.offending_id = Some(item.id);
            }
            r
        })?;
        if std::str::from_utf8(&name).is_err() {
            return Err(Refusal::with_id(
                INVALID,
                item.id,
                format!("definition {} name is not valid UTF-8", fmt_uuid(&item.id)),
            ));
        }
        let member_ids = unsafe {
            copy_uuids_checked(
                item.member_ids,
                item.member_count,
                item.member_byte_len,
                MAX_MEMBERS_PER_DEF,
                outputs,
                false,
                Some((used_bytes, input_limit)),
            )
        }?;
        let archive = unsafe {
            copy_bytes_checked(
                item.archive,
                item.archive_len,
                MAX_ARCHIVE_BYTES,
                outputs,
                Some((used_bytes, input_limit)),
            )
        }
        .map_err(|mut r| {
            if r.offending_id.is_none() {
                r.offending_id = Some(item.id);
            }
            r
        })?;
        out.push(DefData {
            id: item.id,
            index: item.index,
            name,
            member_ids,
            archive,
        });
    }
    Ok(out)
}

fn validate_object(obj: &ObjData, expect_instance_ref: bool) -> Result<(), Refusal> {
    if is_nil(&obj.id) {
        return Err(Refusal::with_id(INVALID, obj.id, "object has nil UUID"));
    }
    if (obj.flags & !OBJ_FLAG_INSTANCE_REF) != 0 {
        return Err(Refusal::with_id(
            INVALID,
            obj.id,
            format!("object {} has unsupported flags", fmt_uuid(&obj.id)),
        ));
    }
    if expect_instance_ref {
        if !obj.is_instance_ref() {
            return Err(Refusal::with_id(
                INVALID,
                obj.id,
                format!(
                    "instance object {} missing INSTANCE_REF flag",
                    fmt_uuid(&obj.id)
                ),
            ));
        }
        if obj.mode > OBJECT_MODE_LOCKED {
            return Err(Refusal::with_id(
                INVALID,
                obj.id,
                format!(
                    "instance object {} has unsupported mode {}",
                    fmt_uuid(&obj.id),
                    obj.mode
                ),
            ));
        }
    } else if obj.mode != OBJECT_MODE_IDEF {
        return Err(Refusal::with_id(
            INVALID,
            obj.id,
            format!(
                "definition member {} must have idef_object mode (3), got {}",
                fmt_uuid(&obj.id),
                obj.mode
            ),
        ));
    }
    if obj.is_instance_ref() && is_nil(&obj.ref_def_id) {
        return Err(Refusal::with_id(
            INVALID,
            obj.id,
            format!(
                "instance reference {} has nil target definition UUID",
                fmt_uuid(&obj.id)
            ),
        ));
    }
    if !obj.is_instance_ref() && !is_nil(&obj.ref_def_id) {
        return Err(Refusal::with_id(
            INVALID,
            obj.id,
            format!(
                "non-instance member {} has non-nil target definition UUID",
                fmt_uuid(&obj.id)
            ),
        ));
    }
    if !obj.xform.iter().all(|v| v.is_finite()) {
        return Err(Refusal::with_id(
            INVALID,
            obj.id,
            format!(
                "object {} transform contains non-finite value",
                fmt_uuid(&obj.id)
            ),
        ));
    }
    Ok(())
}

fn admit_bundle(
    defs: Vec<DefData>,
    members: Vec<ObjData>,
    instances: Vec<ObjData>,
    roots: Vec<Uuid>,
) -> Result<AdmittedBundle, Refusal> {
    let mut all_ids: HashSet<Uuid> = HashSet::new();
    let mut defs_map: HashMap<Uuid, DefData> = HashMap::with_capacity(defs.len());
    let mut def_order: Vec<Uuid> = Vec::with_capacity(defs.len());
    for def in defs {
        if is_nil(&def.id) {
            return Err(Refusal::with_id(INVALID, def.id, "definition has nil UUID"));
        }
        if std::str::from_utf8(&def.name).is_err() {
            return Err(Refusal::with_id(
                INVALID,
                def.id,
                format!("definition {} name is not valid UTF-8", fmt_uuid(&def.id)),
            ));
        }
        if !all_ids.insert(def.id) {
            return Err(Refusal::with_id(
                INVALID,
                def.id,
                format!("duplicate UUID {}", fmt_uuid(&def.id)),
            ));
        }
        let mut seen_m = HashSet::with_capacity(def.member_ids.len());
        for mid in &def.member_ids {
            if is_nil(mid) {
                return Err(Refusal::with_id(
                    INVALID,
                    *mid,
                    format!("definition {} lists nil member UUID", fmt_uuid(&def.id)),
                ));
            }
            if !seen_m.insert(*mid) {
                return Err(Refusal::with_id(
                    INVALID,
                    *mid,
                    format!(
                        "definition {} lists duplicate member {}",
                        fmt_uuid(&def.id),
                        fmt_uuid(mid)
                    ),
                ));
            }
        }
        def_order.push(def.id);
        defs_map.insert(def.id, def);
    }

    let mut members_map: HashMap<Uuid, ObjData> = HashMap::with_capacity(members.len());
    for member in members {
        validate_object(&member, false)?;
        if !all_ids.insert(member.id) {
            return Err(Refusal::with_id(
                INVALID,
                member.id,
                format!("duplicate or colliding UUID {}", fmt_uuid(&member.id)),
            ));
        }
        members_map.insert(member.id, member);
    }

    for inst in &instances {
        validate_object(inst, true)?;
        if !all_ids.insert(inst.id) {
            return Err(Refusal::with_id(
                INVALID,
                inst.id,
                format!("duplicate or colliding UUID {}", fmt_uuid(&inst.id)),
            ));
        }
        if !defs_map.contains_key(&inst.ref_def_id) {
            return Err(Refusal::with_id(
                MISSING_MEMBER,
                inst.ref_def_id,
                format!(
                    "instance {} references missing definition {}",
                    fmt_uuid(&inst.id),
                    fmt_uuid(&inst.ref_def_id)
                ),
            ));
        }
    }

    let target_roots = if roots.is_empty() {
        def_order
    } else {
        for r in &roots {
            if !defs_map.contains_key(r) {
                return Err(Refusal::with_id(
                    MISSING_MEMBER,
                    *r,
                    format!("requested root definition {} is missing", fmt_uuid(r)),
                ));
            }
        }
        roots
    };

    // Iterative 3-color DFS: 1 = visiting (on active path), 2 = visited & topologically ordered.
    let mut color: HashMap<Uuid, u8> = HashMap::with_capacity(target_roots.len());
    let mut topo_defs: Vec<DefData> = Vec::with_capacity(target_roots.len());
    let mut seen_members: HashSet<Uuid> = HashSet::new();
    let mut admitted_members: Vec<ObjData> = Vec::new();

    for root_id in target_roots {
        if color.get(&root_id) == Some(&2) {
            continue;
        }
        color.insert(root_id, 1);
        let mut stack: Vec<(Uuid, usize)> = vec![(root_id, 0)];
        while let Some((def_id, idx)) = stack.last_mut() {
            let cur_def_id = *def_id;
            let Some(def) = defs_map.get(&cur_def_id) else {
                return Err(Refusal::with_id(
                    MISSING_MEMBER,
                    cur_def_id,
                    format!("missing definition {}", fmt_uuid(&cur_def_id)),
                ));
            };
            if let Some(&member_id) = def.member_ids.get(*idx) {
                *idx += 1;
                let Some(member) = members_map.get(&member_id) else {
                    return Err(Refusal::with_id(
                        MISSING_MEMBER,
                        member_id,
                        format!(
                            "missing member {} referenced by definition {}",
                            fmt_uuid(&member_id),
                            fmt_uuid(&cur_def_id)
                        ),
                    ));
                };
                if seen_members.insert(member_id) {
                    admitted_members.push(member.clone());
                }
                if member.is_instance_ref() {
                    let child_def_id = member.ref_def_id;
                    if !defs_map.contains_key(&child_def_id) {
                        return Err(Refusal::with_id(
                            MISSING_MEMBER,
                            child_def_id,
                            format!(
                                "missing nested definition {} referenced by member {} in definition {}",
                                fmt_uuid(&child_def_id),
                                fmt_uuid(&member_id),
                                fmt_uuid(&cur_def_id)
                            ),
                        ));
                    }
                    match color.get(&child_def_id) {
                        Some(&1) => {
                            return Err(Refusal::with_id(
                                CYCLE,
                                child_def_id,
                                format!(
                                    "cyclic block definition reference: {} -> {}",
                                    fmt_uuid(&cur_def_id),
                                    fmt_uuid(&child_def_id)
                                ),
                            ));
                        }
                        Some(&2) => {}
                        _ => {
                            color.insert(child_def_id, 1);
                            stack.push((child_def_id, 0));
                        }
                    }
                }
            } else {
                stack.pop();
                color.insert(cur_def_id, 2);
                topo_defs.push(def.clone());
            }
        }
    }

    let admitted_instances: Vec<ObjData> = instances
        .into_iter()
        .filter(|inst| color.get(&inst.ref_def_id) == Some(&2))
        .collect();

    Ok(AdmittedBundle {
        definitions: topo_defs,
        members: admitted_members,
        instances: admitted_instances,
    })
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

fn encode_definition_record(out: &mut Vec<u8>, def: &DefData) -> Result<(), Refusal> {
    let members_bytes = def
        .member_ids
        .len()
        .checked_mul(16)
        .ok_or_else(|| Refusal::new(LIMIT, "definition member list overflow"))?;
    let payload_len = members_bytes
        .checked_add(def.name.len())
        .and_then(|n| n.checked_add(def.archive.len()))
        .ok_or_else(|| Refusal::new(LIMIT, "definition payload overflow"))?;
    let rec_size_usize = DEFINITION_PREFIX_SIZE
        .checked_add(payload_len)
        .ok_or_else(|| Refusal::new(LIMIT, "definition record overflow"))?;
    let rec_size = u32::try_from(rec_size_usize)
        .map_err(|_| Refusal::new(LIMIT, "definition record exceeds u32"))?;

    put_u32(out, ABI_VERSION);
    put_u32(out, rec_size);
    put_u32(out, KIND_DEFINITION);
    put_u32(out, 0);
    out.extend_from_slice(&def.id);
    put_i32(out, def.index);
    put_u32(out, 0);
    put_u64(out, def.member_ids.len() as u64);
    put_u64(out, def.name.len() as u64);
    put_u64(out, def.archive.len() as u64);
    for mid in &def.member_ids {
        out.extend_from_slice(mid);
    }
    out.extend_from_slice(&def.name);
    out.extend_from_slice(&def.archive);
    Ok(())
}

fn encode_object_record(out: &mut Vec<u8>, kind: u32, obj: &ObjData) -> Result<(), Refusal> {
    let payload_len = obj
        .geometry
        .len()
        .checked_add(obj.attributes.len())
        .ok_or_else(|| Refusal::new(LIMIT, "object payload overflow"))?;
    let rec_size_usize = OBJECT_PREFIX_SIZE
        .checked_add(payload_len)
        .ok_or_else(|| Refusal::new(LIMIT, "object record overflow"))?;
    let rec_size = u32::try_from(rec_size_usize)
        .map_err(|_| Refusal::new(LIMIT, "object record exceeds u32"))?;

    put_u32(out, ABI_VERSION);
    put_u32(out, rec_size);
    put_u32(out, kind);
    put_u32(out, obj.flags);
    out.extend_from_slice(&obj.id);
    out.extend_from_slice(&obj.ref_def_id);
    put_i32(out, obj.index);
    put_i32(out, obj.layer_index);
    put_u32(out, obj.mode);
    put_u32(out, 0);
    for val in &obj.xform {
        out.extend_from_slice(&val.to_le_bytes());
    }
    put_u64(out, obj.geometry.len() as u64);
    put_u64(out, obj.attributes.len() as u64);
    out.extend_from_slice(&obj.geometry);
    out.extend_from_slice(&obj.attributes);
    Ok(())
}

fn finalize_with_header_sha(
    out: &mut [u8],
    header_size: usize,
    total_off: usize,
    sha_off: usize,
) -> Result<(), Refusal> {
    let total = out.len() as u64;
    if total > MAX_BUNDLE_BYTES {
        return Err(Refusal::new(LIMIT, "serialized bundle exceeds 512 MiB"));
    }
    let payload = out
        .get(header_size..)
        .ok_or_else(|| Refusal::new(CORRUPT, "missing header slice"))?;
    let digest: [u8; 32] = Sha256::digest(payload).into();
    let total_slot = out
        .get_mut(total_off..total_off + 8)
        .ok_or_else(|| Refusal::new(CORRUPT, "invalid header total offset"))?;
    total_slot.copy_from_slice(&total.to_le_bytes());
    let sha_slot = out
        .get_mut(sha_off..sha_off + 32)
        .ok_or_else(|| Refusal::new(CORRUPT, "invalid header sha offset"))?;
    sha_slot.copy_from_slice(&digest);
    Ok(())
}

fn serialize_bundle(token: u64, bundle: &AdmittedBundle) -> Result<Vec<u8>, Refusal> {
    let mut out = Vec::with_capacity(BUNDLE_HEADER_SIZE);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, BUNDLE_HEADER_SIZE as u32);
    put_u32(&mut out, KIND_HEADER);
    put_u32(&mut out, 0);
    put_u64(&mut out, token);
    put_u64(&mut out, bundle.definitions.len() as u64);
    put_u64(&mut out, bundle.members.len() as u64);
    put_u64(&mut out, bundle.instances.len() as u64);
    put_u64(&mut out, 0); // total_bytes placeholder (offset 48)
    out.extend_from_slice(&[0u8; 32]); // payload_sha256 placeholder (offset 56)

    for def in &bundle.definitions {
        encode_definition_record(&mut out, def)?;
        if out.len() as u64 > MAX_BUNDLE_BYTES {
            return Err(Refusal::new(LIMIT, "bundle size exceeds limit"));
        }
    }
    for member in &bundle.members {
        encode_object_record(&mut out, KIND_MEMBER, member)?;
        if out.len() as u64 > MAX_BUNDLE_BYTES {
            return Err(Refusal::new(LIMIT, "bundle size exceeds limit"));
        }
    }
    for inst in &bundle.instances {
        encode_object_record(&mut out, KIND_INSTANCE, inst)?;
        if out.len() as u64 > MAX_BUNDLE_BYTES {
            return Err(Refusal::new(LIMIT, "bundle size exceeds limit"));
        }
    }

    finalize_with_header_sha(&mut out, BUNDLE_HEADER_SIZE, 48, 56)?;
    Ok(out)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Refusal> {
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| Refusal::new(CORRUPT, "bundle offset overflow"))?;
        let slice = self
            .bytes
            .get(self.at..end)
            .ok_or_else(|| Refusal::new(CORRUPT, "truncated bundle record"))?;
        self.at = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, Refusal> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b
            .try_into()
            .map_err(|_| Refusal::new(CORRUPT, "u32 slice error"))?;
        Ok(u32::from_le_bytes(arr))
    }

    fn i32(&mut self) -> Result<i32, Refusal> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b
            .try_into()
            .map_err(|_| Refusal::new(CORRUPT, "i32 slice error"))?;
        Ok(i32::from_le_bytes(arr))
    }

    fn u64(&mut self) -> Result<u64, Refusal> {
        let b = self.take(8)?;
        let arr: [u8; 8] = b
            .try_into()
            .map_err(|_| Refusal::new(CORRUPT, "u64 slice error"))?;
        Ok(u64::from_le_bytes(arr))
    }

    fn f64(&mut self) -> Result<f64, Refusal> {
        let b = self.take(8)?;
        let arr: [u8; 8] = b
            .try_into()
            .map_err(|_| Refusal::new(CORRUPT, "f64 slice error"))?;
        Ok(f64::from_le_bytes(arr))
    }

    fn uuid(&mut self) -> Result<Uuid, Refusal> {
        let b = self.take(16)?;
        b.try_into()
            .map_err(|_| Refusal::new(CORRUPT, "uuid slice error"))
    }
}

fn decode_definition_record(cur: &mut Cursor<'_>) -> Result<DefData, Refusal> {
    let start = cur.at;
    let abi = cur.u32()?;
    let rec_size = cur.u32()? as usize;
    let kind = cur.u32()?;
    let flags = cur.u32()?;
    if abi != ABI_VERSION
        || kind != KIND_DEFINITION
        || flags != 0
        || rec_size < DEFINITION_PREFIX_SIZE
    {
        return Err(Refusal::new(CORRUPT, "invalid definition record header"));
    }
    let id = cur.uuid()?;
    let index = cur.i32()?;
    let reserved = cur.u32()?;
    if reserved != 0 {
        return Err(Refusal::new(
            CORRUPT,
            "non-zero reserved field in definition",
        ));
    }
    let member_count_u64 = cur.u64()?;
    let name_len_u64 = cur.u64()?;
    let archive_len_u64 = cur.u64()?;
    if member_count_u64 > MAX_MEMBERS_PER_DEF
        || name_len_u64 > MAX_NAME_BYTES
        || archive_len_u64 > MAX_ARCHIVE_BYTES
    {
        return Err(Refusal::new(LIMIT, "definition record field exceeds limit"));
    }
    let member_count = usize::try_from(member_count_u64)
        .map_err(|_| Refusal::new(LIMIT, "member count overflow"))?;
    let name_len =
        usize::try_from(name_len_u64).map_err(|_| Refusal::new(LIMIT, "name length overflow"))?;
    let archive_len = usize::try_from(archive_len_u64)
        .map_err(|_| Refusal::new(LIMIT, "archive length overflow"))?;
    let expected_size = member_count
        .checked_mul(16)
        .and_then(|n| n.checked_add(name_len))
        .and_then(|n| n.checked_add(archive_len))
        .and_then(|n| n.checked_add(DEFINITION_PREFIX_SIZE))
        .ok_or_else(|| Refusal::new(CORRUPT, "definition record size overflow"))?;
    if rec_size != expected_size {
        return Err(Refusal::new(CORRUPT, "definition record_size mismatch"));
    }
    let mut member_ids = Vec::with_capacity(member_count);
    for _ in 0..member_count {
        member_ids.push(cur.uuid()?);
    }
    let name = cur.take(name_len)?.to_vec();
    let archive = cur.take(archive_len)?.to_vec();
    if cur.at != start + rec_size {
        return Err(Refusal::new(CORRUPT, "definition record length mismatch"));
    }
    Ok(DefData {
        id,
        index,
        name,
        member_ids,
        archive,
    })
}

fn decode_object_record(cur: &mut Cursor<'_>, expected_kind: u32) -> Result<ObjData, Refusal> {
    let start = cur.at;
    let abi = cur.u32()?;
    let rec_size = cur.u32()? as usize;
    let kind = cur.u32()?;
    let flags = cur.u32()?;
    if abi != ABI_VERSION || kind != expected_kind || rec_size < OBJECT_PREFIX_SIZE {
        return Err(Refusal::new(CORRUPT, "invalid object record header"));
    }
    let id = cur.uuid()?;
    let ref_def_id = cur.uuid()?;
    let index = cur.i32()?;
    let layer_index = cur.i32()?;
    let mode = cur.u32()?;
    let reserved = cur.u32()?;
    if reserved != 0 {
        return Err(Refusal::new(CORRUPT, "non-zero reserved field in object"));
    }
    let mut xform = [0.0f64; 16];
    for slot in &mut xform {
        *slot = cur.f64()?;
    }
    let geom_len_u64 = cur.u64()?;
    let attr_len_u64 = cur.u64()?;
    if geom_len_u64 > MAX_ARCHIVE_BYTES || attr_len_u64 > MAX_ARCHIVE_BYTES {
        return Err(Refusal::new(LIMIT, "object archive exceeds limit"));
    }
    let geom_len = usize::try_from(geom_len_u64)
        .map_err(|_| Refusal::new(LIMIT, "geometry length overflow"))?;
    let attr_len = usize::try_from(attr_len_u64)
        .map_err(|_| Refusal::new(LIMIT, "attributes length overflow"))?;
    let expected_size = geom_len
        .checked_add(attr_len)
        .and_then(|n| n.checked_add(OBJECT_PREFIX_SIZE))
        .ok_or_else(|| Refusal::new(CORRUPT, "object record size overflow"))?;
    if rec_size != expected_size {
        return Err(Refusal::new(CORRUPT, "object record_size mismatch"));
    }
    let geometry = cur.take(geom_len)?.to_vec();
    let attributes = cur.take(attr_len)?.to_vec();
    if cur.at != start + rec_size {
        return Err(Refusal::new(CORRUPT, "object record length mismatch"));
    }
    Ok(ObjData {
        id,
        ref_def_id,
        index,
        layer_index,
        mode,
        flags,
        xform,
        geometry,
        attributes,
    })
}

fn decode_and_admit_bundle(bytes: &[u8]) -> Result<AdmittedBundle, Refusal> {
    if bytes.len() as u64 > MAX_BUNDLE_BYTES {
        return Err(Refusal::new(LIMIT, "bundle exceeds 512 MiB limit"));
    }
    let mut cur = Cursor { bytes, at: 0 };
    let abi = cur.u32()?;
    let rec_size = cur.u32()? as usize;
    let kind = cur.u32()?;
    let flags = cur.u32()?;
    if abi != ABI_VERSION || rec_size != BUNDLE_HEADER_SIZE || kind != KIND_HEADER || flags != 0 {
        return Err(Refusal::new(CORRUPT, "invalid bundle header record"));
    }
    let _source_token = cur.u64()?;
    let def_count_u64 = cur.u64()?;
    let member_count_u64 = cur.u64()?;
    let instance_count_u64 = cur.u64()?;
    let total_bytes = cur.u64()?;
    let expected_sha = cur.take(32)?;
    if total_bytes != bytes.len() as u64 {
        return Err(Refusal::new(CORRUPT, "bundle total_bytes mismatch"));
    }
    let payload = bytes
        .get(BUNDLE_HEADER_SIZE..)
        .ok_or_else(|| Refusal::new(CORRUPT, "missing bundle payload"))?;
    let actual_sha: [u8; 32] = Sha256::digest(payload).into();
    if actual_sha.as_slice() != expected_sha {
        return Err(Refusal::new(CORRUPT, "bundle payload SHA-256 mismatch"));
    }
    if def_count_u64 > MAX_DEFINITIONS
        || member_count_u64 > MAX_OBJECTS
        || instance_count_u64 > MAX_OBJECTS
    {
        return Err(Refusal::new(LIMIT, "bundle counts exceed limits"));
    }
    let def_count = usize::try_from(def_count_u64)
        .map_err(|_| Refusal::new(LIMIT, "definition count overflow"))?;
    let member_count = usize::try_from(member_count_u64)
        .map_err(|_| Refusal::new(LIMIT, "member count overflow"))?;
    let instance_count = usize::try_from(instance_count_u64)
        .map_err(|_| Refusal::new(LIMIT, "instance count overflow"))?;
    let min_bytes = def_count_u64
        .checked_mul(DEFINITION_PREFIX_SIZE as u64)
        .and_then(|n| {
            member_count_u64
                .checked_mul(OBJECT_PREFIX_SIZE as u64)
                .and_then(|m| n.checked_add(m))
        })
        .and_then(|n| {
            instance_count_u64
                .checked_mul(OBJECT_PREFIX_SIZE as u64)
                .and_then(|i| n.checked_add(i))
        })
        .ok_or_else(|| Refusal::new(CORRUPT, "bundle minimum payload size overflow"))?;
    if min_bytes > payload.len() as u64 {
        return Err(Refusal::new(
            CORRUPT,
            "bundle record counts exceed payload length",
        ));
    }

    let mut defs = Vec::with_capacity(def_count);
    for _ in 0..def_count {
        defs.push(decode_definition_record(&mut cur)?);
    }
    let mut members = Vec::with_capacity(member_count);
    for _ in 0..member_count {
        members.push(decode_object_record(&mut cur, KIND_MEMBER)?);
    }
    let mut instances = Vec::with_capacity(instance_count);
    for _ in 0..instance_count {
        instances.push(decode_object_record(&mut cur, KIND_INSTANCE)?);
    }
    if cur.at != bytes.len() {
        return Err(Refusal::new(CORRUPT, "trailing bytes after bundle records"));
    }

    admit_bundle(defs, members, instances, Vec::new())
}

fn serialize_replace_plan(
    token: u64,
    flags: u32,
    removals: &[(u32, Uuid)],
    bundle: &AdmittedBundle,
) -> Result<Vec<u8>, Refusal> {
    let mut out = Vec::with_capacity(REPLACE_HEADER_SIZE);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, REPLACE_HEADER_SIZE as u32);
    put_u32(&mut out, KIND_REPLACE_HEADER);
    put_u32(&mut out, flags);
    put_u64(&mut out, token);
    put_u64(&mut out, removals.len() as u64);
    put_u64(&mut out, bundle.members.len() as u64);
    put_u64(&mut out, bundle.definitions.len() as u64);
    put_u64(&mut out, bundle.instances.len() as u64);
    put_u64(&mut out, 0); // total_bytes placeholder (offset 56)
    out.extend_from_slice(&[0u8; 32]); // payload_sha256 placeholder (offset 64)

    for (target_kind, id) in removals {
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, REMOVE_RECORD_SIZE as u32);
        put_u32(&mut out, KIND_REMOVE);
        put_u32(&mut out, *target_kind);
        out.extend_from_slice(id);
    }
    for member in &bundle.members {
        encode_object_record(&mut out, KIND_MEMBER, member)?;
        if out.len() as u64 > MAX_BUNDLE_BYTES {
            return Err(Refusal::new(LIMIT, "replacement plan exceeds limit"));
        }
    }
    for def in &bundle.definitions {
        encode_definition_record(&mut out, def)?;
        if out.len() as u64 > MAX_BUNDLE_BYTES {
            return Err(Refusal::new(LIMIT, "replacement plan exceeds limit"));
        }
    }
    for inst in &bundle.instances {
        encode_object_record(&mut out, KIND_INSTANCE, inst)?;
        if out.len() as u64 > MAX_BUNDLE_BYTES {
            return Err(Refusal::new(LIMIT, "replacement plan exceeds limit"));
        }
    }

    finalize_with_header_sha(&mut out, REPLACE_HEADER_SIZE, 56, 64)?;
    Ok(out)
}

unsafe fn extract_inner(req: &ExtractRequestV1, outputs: &OutputTargets) -> Result<u64, Refusal> {
    unsafe { preflight_extract_overlaps(req, outputs) }?;
    if req.flags != 0 || req.reserved != 0 {
        return Err(Refusal::new(INVALID, "unsupported extract request flags"));
    }
    let mut used_bytes = 0u64;
    let defs = unsafe {
        read_definition_inputs(
            req.definitions,
            req.definition_count,
            outputs,
            &mut used_bytes,
            MAX_BUNDLE_BYTES,
        )
    }?;
    let members = unsafe {
        read_object_inputs(
            req.members,
            req.member_count,
            outputs,
            &mut used_bytes,
            MAX_BUNDLE_BYTES,
        )
    }?;
    let instances = unsafe {
        read_object_inputs(
            req.instances,
            req.instance_count,
            outputs,
            &mut used_bytes,
            MAX_BUNDLE_BYTES,
        )
    }?;
    let roots = unsafe {
        copy_uuids_checked(
            req.root_def_ids,
            req.root_def_count,
            req.root_def_byte_len,
            MAX_DEFINITIONS,
            outputs,
            false,
            Some((&mut used_bytes, MAX_BUNDLE_BYTES)),
        )
    }?;
    let admitted = admit_bundle(defs, members, instances, roots)?;
    let mut serialized = serialize_bundle(0, &admitted)?;

    let mut guard = store().map_err(|s| Refusal::new(s, "bundle store lock poisoned"))?;
    let (token, generation, slot_idx) = guard
        .reserve_token()
        .map_err(|s| Refusal::new(s, "bundle store capacity reached"))?;
    if let Some(slot) = serialized.get_mut(16..24) {
        slot.copy_from_slice(&token.to_le_bytes());
    }
    guard
        .commit(generation, slot_idx, serialized)
        .map_err(|s| Refusal::new(s, "bundle commit failed"))?;
    Ok(token)
}

unsafe fn replace_inner(req: &ReplaceRequestV1, outputs: &OutputTargets) -> Result<u64, Refusal> {
    unsafe { preflight_replace_overlaps(req, outputs) }?;
    if (req.flags & !REPLACE_FLAG_ALL) != 0 || req.reserved != 0 {
        return Err(Refusal::new(INVALID, "unsupported replace request flags"));
    }
    let mut existing_budget = 0u64;
    let existing_defs = unsafe {
        copy_uuids_checked(
            req.existing_def_ids,
            req.existing_def_count,
            req.existing_def_byte_len,
            MAX_DEFINITIONS,
            outputs,
            false,
            Some((&mut existing_budget, MAX_EXISTING_ID_BYTES)),
        )
    }?;
    let existing_objs = unsafe {
        copy_uuids_checked(
            req.existing_obj_ids,
            req.existing_obj_count,
            req.existing_obj_byte_len,
            MAX_OBJECTS,
            outputs,
            false,
            Some((&mut existing_budget, MAX_EXISTING_ID_BYTES)),
        )
    }?;

    let use_token = req.bundle_token != 0;
    let use_bytes = !req.bundle_bytes.is_null() || req.bundle_len != 0;
    if use_token == use_bytes {
        return Err(Refusal::new(
            INVALID,
            "supply exactly one of bundle_token or bundle_bytes",
        ));
    }

    let raw_bundle: Arc<[u8]> = if use_bytes {
        let mut bundle_budget = 0u64;
        let vec = unsafe {
            copy_bytes_checked(
                req.bundle_bytes,
                req.bundle_len,
                MAX_BUNDLE_BYTES,
                outputs,
                Some((&mut bundle_budget, MAX_BUNDLE_BYTES)),
            )
        }?;
        Arc::from(vec)
    } else {
        let guard = store().map_err(|s| Refusal::new(s, "bundle store lock poisoned"))?;
        let entry = guard
            .get(req.bundle_token)
            .map_err(|s| Refusal::new(s, "bundle token unavailable"))?;
        match entry.lifecycle {
            Lifecycle::Active => Arc::clone(&entry.bytes),
            Lifecycle::Cancelled => {
                return Err(Refusal::new(CANCELLED, "bundle token was cancelled"))
            }
            Lifecycle::Closing => return Err(Refusal::new(CLOSED, "bundle token is closing")),
        }
    };

    let admitted = decode_and_admit_bundle(&raw_bundle)?;

    let replace_all = (req.flags & REPLACE_FLAG_ALL) != 0;
    let incoming_obj_ids: HashSet<Uuid> = admitted
        .members
        .iter()
        .chain(admitted.instances.iter())
        .map(|o| o.id)
        .collect();
    let incoming_def_ids: HashSet<Uuid> = admitted.definitions.iter().map(|d| d.id).collect();

    let mut removals = Vec::new();
    for id in &existing_objs {
        if replace_all || incoming_obj_ids.contains(id) {
            removals.push((REMOVE_TARGET_OBJECT, *id));
        }
    }
    for id in &existing_defs {
        if replace_all || incoming_def_ids.contains(id) {
            removals.push((REMOVE_TARGET_DEFINITION, *id));
        }
    }
    let mut serialized = serialize_replace_plan(0, req.flags, &removals, &admitted)?;

    let mut guard = store().map_err(|s| Refusal::new(s, "bundle store lock poisoned"))?;
    if use_token {
        let src = guard
            .get(req.bundle_token)
            .map_err(|s| Refusal::new(s, "bundle token unavailable"))?;
        match src.lifecycle {
            Lifecycle::Active => {}
            Lifecycle::Cancelled => {
                return Err(Refusal::new(CANCELLED, "bundle token was cancelled"));
            }
            Lifecycle::Closing => {
                return Err(Refusal::new(CLOSED, "bundle token is closing"));
            }
        }
    }
    let (token, generation, slot_idx) = guard
        .reserve_token()
        .map_err(|s| Refusal::new(s, "bundle store capacity reached"))?;
    if let Some(slot) = serialized.get_mut(16..24) {
        slot.copy_from_slice(&token.to_le_bytes());
    }
    guard
        .commit(generation, slot_idx, serialized)
        .map_err(|s| Refusal::new(s, "replacement plan commit failed"))?;
    Ok(token)
}

#[no_mangle]
pub extern "C" fn narwhal_definition_bundle_abi() -> u32 {
    ABI_VERSION
}

/// Extract an exact block-definition/member closure bundle into immutable C v1
/// records owned by Rust and identified by `*token`.
///
/// # Safety
/// `request` must address one aligned `ExtractRequestV1`; `token` must address
/// one aligned, exclusive, writable `u64`. All spans in `request` must be valid
/// for the duration of this call and must not alias any output pointer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_definition_bundle_extract_v1(
    request: *const ExtractRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null()
        || token.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<ExtractRequestV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    // SAFETY: non-null pointer; `read_unaligned` validates header before forming full read.
    let (abi_ver, rec_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_ver != ABI_VERSION || rec_size != EXTRACT_REQ_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and accepted `record_size`.
    let req = unsafe { std::ptr::read(request) };
    let outputs = match OutputTargets::new(
        token,
        req.error_out,
        req.error_capacity,
        req.error_len,
        req.offending_id,
    ) {
        Ok(o) => o,
        Err(status) => return status,
    };
    let req_span = Span {
        start: request as usize,
        len: EXTRACT_REQ_SIZE as usize,
    };
    if outputs.reject_overlap(req_span).is_err() {
        return INVALID;
    }

    match catch_unwind(AssertUnwindSafe(|| unsafe {
        extract_inner(&req, &outputs)
    })) {
        Ok(Ok(new_token)) => {
            // SAFETY: exclusive, aligned, non-overlapping writable `u64`.
            unsafe { *token = new_token };
            OK
        }
        Ok(Err(refusal)) => {
            if refusal.write_diagnostics {
                outputs.write_refusal(&refusal);
            }
            refusal.status
        }
        Err(_) => PANIC,
    }
}

/// Validate a C v1 bundle (either via `bundle_bytes` or live `bundle_token`) and
/// produce an ordered private replacement plan token.
///
/// # Safety
/// `request` must address one aligned `ReplaceRequestV1`; `token` must address
/// one aligned, exclusive, writable `u64`. All spans in `request` must be valid
/// for this call and must not alias any output pointer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_definition_bundle_replace_v1(
    request: *const ReplaceRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null()
        || token.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<ReplaceRequestV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    // SAFETY: non-null pointer; `read_unaligned` validates header before full read.
    let (abi_ver, rec_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_ver != ABI_VERSION || rec_size != REPLACE_REQ_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and accepted `record_size`.
    let req = unsafe { std::ptr::read(request) };
    let outputs = match OutputTargets::new(
        token,
        req.error_out,
        req.error_capacity,
        req.error_len,
        req.offending_id,
    ) {
        Ok(o) => o,
        Err(status) => return status,
    };
    let req_span = Span {
        start: request as usize,
        len: REPLACE_REQ_SIZE as usize,
    };
    if outputs.reject_overlap(req_span).is_err() {
        return INVALID;
    }

    match catch_unwind(AssertUnwindSafe(|| unsafe {
        replace_inner(&req, &outputs)
    })) {
        Ok(Ok(new_token)) => {
            // SAFETY: exclusive, aligned, non-overlapping writable `u64`.
            unsafe { *token = new_token };
            OK
        }
        Ok(Err(refusal)) => {
            if refusal.write_diagnostics {
                outputs.write_refusal(&refusal);
            }
            refusal.status
        }
        Err(_) => PANIC,
    }
}

struct InFlightReadGuard {
    token: u64,
    active: bool,
}

impl Drop for InFlightReadGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut guard) = store() {
            if let Ok(entry) = guard.get_mut(self.token) {
                entry.in_flight_reads = entry.in_flight_reads.saturating_sub(1);
            }
        }
    }
}

/// Read the immutable C v1 record stream for `token` with caller-capacity
/// semantics: returns required length (`>= 0`) and copies only when
/// `capacity >= required_len` and `output != NULL`. Insufficient capacity leaves
/// `output` byte-for-byte untouched. Dead/cancelled/closing tokens return `< 0`.
///
/// # Safety
/// `output` must address `capacity` writable bytes (or be null with
/// `capacity == 0` for a length query).
#[no_mangle]
pub unsafe extern "C" fn narwhal_definition_bundle_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (output.is_null() && capacity != 0) || !mut_span_is_valid(output, capacity) {
        return -(INVALID as i64);
    }
    type ReadSlice = (usize, Option<Arc<[u8]>>, InFlightReadGuard);
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<ReadSlice, i32> {
        let mut guard = store()?;
        let entry = guard.get_mut(token)?;
        match entry.lifecycle {
            Lifecycle::Active => {
                let len = entry.bytes.len();
                if !output.is_null() && capacity >= len && len > 0 {
                    entry.in_flight_reads = entry.in_flight_reads.checked_add(1).ok_or(LIMIT)?;
                    Ok((
                        len,
                        Some(Arc::clone(&entry.bytes)),
                        InFlightReadGuard {
                            token,
                            active: true,
                        },
                    ))
                } else {
                    Ok((
                        len,
                        None,
                        InFlightReadGuard {
                            token,
                            active: false,
                        },
                    ))
                }
            }
            Lifecycle::Cancelled => Err(CANCELLED),
            Lifecycle::Closing => Err(CLOSED),
        }
    }));
    match result {
        Ok(Ok((len, Some(bytes), _read_guard))) => {
            // SAFETY: `capacity >= len`, `!output.is_null()`, non-wrapping span validated above.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, len);
            }
            len as i64
        }
        Ok(Ok((len, None, _read_guard))) => len as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Close and drain `token`: marks `token` `CLOSING` (rejecting new leases,
/// reads, and token-based replacements). If active leases or in-flight reads
/// remain (`> 0`), leaves `token` alive and returns `BUSY` (caller must retain
/// and retry). Once drained to 0, frees `token` and returns `OK`.
#[no_mangle]
pub extern "C" fn narwhal_definition_bundle_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut guard = store()?;
        let Some((gen_part, idx)) = BundleStore::decode_token(token) else {
            return Err(ABSENT);
        };
        let entry = guard
            .slots
            .get_mut(idx)
            .and_then(|s| s.as_mut())
            .ok_or(ABSENT)?;
        if entry.generation != gen_part {
            return Err(STALE);
        }
        entry.lifecycle = Lifecycle::Closing;
        if entry.active_leases > 0 || entry.in_flight_reads > 0 {
            return Err(BUSY);
        }
        if let Some(slot) = guard.slots.get_mut(idx) {
            *slot = None;
        }
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Acquire an external lease on `token`. Fails with `CLOSED` if `token` is
/// closing, or `CANCELLED` if cancelled.
///
/// # Safety
/// `lease_token` must address one aligned, exclusive, writable `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_definition_bundle_lease_acquire_v1(
    token: u64,
    lease_token: *mut u64,
) -> i32 {
    if lease_token.is_null() || !(lease_token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<u64, i32> {
        let mut guard = store()?;
        let lifecycle = {
            let entry = guard.get(token)?;
            entry.lifecycle
        };
        match lifecycle {
            Lifecycle::Active => {}
            Lifecycle::Cancelled => return Err(CANCELLED),
            Lifecycle::Closing => return Err(CLOSED),
        }
        let mut lt = guard.next_lease_token;
        while lt == 0 || guard.leases.contains_key(&lt) {
            lt = lt.checked_add(1).ok_or(LIMIT)?;
        }
        let next_lt = lt.checked_add(1).ok_or(LIMIT)?;
        let entry = guard.get_mut(token)?;
        entry.active_leases = entry.active_leases.checked_add(1).ok_or(LIMIT)?;
        guard.next_lease_token = next_lt;
        guard.leases.insert(
            lt,
            LeaseEntry {
                bundle_token: token,
            },
        );
        Ok(lt)
    })) {
        Ok(Ok(lt)) => {
            // SAFETY: non-null, aligned writable `u64`.
            unsafe { *lease_token = lt };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Release a previously acquired `lease_token`. Returns `ABSENT` if unknown or
/// already released.
#[no_mangle]
pub extern "C" fn narwhal_definition_bundle_lease_release_v1(lease_token: u64) -> i32 {
    if lease_token == 0 {
        return ABSENT;
    }
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut guard = store()?;
        let lease = guard.leases.remove(&lease_token).ok_or(ABSENT)?;
        if let Ok(entry) = guard.get_mut(lease.bundle_token) {
            entry.active_leases = entry.active_leases.saturating_sub(1);
        }
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Cancel pending use of `token`. Subsequent `read_v1`, `lease_acquire_v1`, and
/// token-based `replace_v1` calls refuse with `CANCELLED` (or `CLOSED` if
/// already closing). Idempotent on an already-cancelled token.
#[no_mangle]
pub extern "C" fn narwhal_definition_bundle_cancel_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut guard = store()?;
        let entry = guard.get_mut(token)?;
        match entry.lifecycle {
            Lifecycle::Closing => return Err(CLOSED),
            Lifecycle::Cancelled => return Ok(()),
            Lifecycle::Active => entry.lifecycle = Lifecycle::Cancelled,
        }
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}
