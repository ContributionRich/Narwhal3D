// SPDX-License-Identifier: GPL-3.0-or-later
//! CPython-free owned document-mirror facade (#663, OURS policy).
//!
//! Owns the bounded generation-tagged handle registry, close-and-drain read-lease
//! lifecycle, C ABI v1 exports (`narwhal_owned_mirror_facade_*_v1`), and safe
//! Rust wrapper (`OwnedMirrorFacade`, `MirrorHandle`, `MirrorLease`).
//!
//! SDK operations (openNURBS file read, private-copy write, record extraction,
//! model destruction) execute in C++ glue (`owned_mirror_facade.cpp`) outside
//! all Rust registry locks.

use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};

pub const ABI_VERSION: u32 = 1;
// OURS: bounded admission limits for owned mirror facade slots, leases, paths, and streams.
pub const MAX_MIRRORS: usize = 256;
pub const MAX_LEASES_PER_MIRROR: usize = 256;
pub const MAX_PATH_BYTES: usize = 4096;
pub const MAX_RECORD_BYTES: usize = 512 * 1024 * 1024;

pub const OK: i32 = 0;
pub const MALFORMED: i32 = 1;
pub const VERSION_MISMATCH: i32 = 2;
pub const CAPACITY: i32 = 3;
pub const STALE: i32 = 4;
pub const BUSY: i32 = 5;
pub const FAILED: i32 = 6;
pub const CLOSED: i32 = 7;
pub const LIMIT: i32 = 8;
pub const UNAVAILABLE: i32 = 9;

pub type OpenModelFn = unsafe extern "C" fn(usize, *const u8, usize, *mut u64, *mut u8) -> i32;
pub type ReadRecordsFn =
    unsafe extern "C" fn(usize, u64, *mut *const u8, *mut usize, *mut u64) -> i32;
pub type FreeBufferFn = unsafe extern "C" fn(usize, u64);
pub type WriteCopyFn = unsafe extern "C" fn(usize, u64, *const u8, usize, *const u8, usize) -> i32;
pub type DestroyModelFn = unsafe extern "C" fn(usize, u64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BackendV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub ctx: usize,
    pub open_model: Option<OpenModelFn>,
    pub read_records: Option<ReadRecordsFn>,
    pub free_buffer: Option<FreeBufferFn>,
    pub write_copy: Option<WriteCopyFn>,
    pub destroy_model: Option<DestroyModelFn>,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OpenRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub path: *const u8,
    pub path_len: u64,
    pub backend: *const BackendV1,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenResultV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub generation: u64,
    pub model_uuid: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RetainRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub owner_token: u64,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetainResultV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub lease_token: u64,
    pub generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RecordsRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub flags: u64,
    pub output: *mut u8,
    pub capacity: u64,
    pub required_len: *mut u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordsHeaderV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub generation: u64,
    pub record_count: u32,
    pub object_count: u32,
    pub stream_len: u64,
    pub stream_sha256: [u8; 32],
    pub model_uuid: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WriteCopyRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub token: u64,
    pub path: *const u8,
    pub path_len: u64,
    pub archive_path: *const u8,
    pub archive_path_len: u64,
    pub reserved: u64,
}

pub const RECORDS_HEADER_SIZE: usize = size_of::<RecordsHeaderV1>();

#[derive(Clone, Copy)]
struct VerifiedBackend {
    ctx: usize,
    open_model: OpenModelFn,
    read_records: ReadRecordsFn,
    free_buffer: FreeBufferFn,
    write_copy: WriteCopyFn,
    destroy_model: DestroyModelFn,
}

// SAFETY: backend callbacks and ctx are thread-safe C ABI function pointers + opaque handle
// managed under the caller's backend lifetime contract (identical to host_core callbacks).
unsafe impl Send for VerifiedBackend {}
unsafe impl Sync for VerifiedBackend {}

struct MirrorEntry {
    generation: u32,
    sdk_model: u64,
    model_uuid: [u8; 16],
    backend: VerifiedBackend,
    owner_closed: bool,
    in_flight: usize,
    next_lease_id: u16,
    leases: BTreeSet<u16>,
}

struct SlotState {
    next_generation: u32,
    entry: Option<MirrorEntry>,
}

struct Registry {
    slots: Vec<SlotState>,
    default_backend: Option<VerifiedBackend>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> Result<std::sync::MutexGuard<'static, Registry>, i32> {
    REGISTRY
        .get_or_init(|| {
            Mutex::new(Registry {
                slots: Vec::new(),
                default_backend: None,
            })
        })
        .lock()
        .map_err(|_| FAILED)
}

#[derive(Clone, Copy)]
struct DecodedToken {
    slot_idx: usize,
    lease_id: u16,
    generation: u32,
}

fn encode_token(slot_idx: usize, lease_id: u16, generation: u32) -> Option<u64> {
    let slot_1based = u16::try_from(slot_idx.checked_add(1)?).ok()?;
    if slot_1based == 0 || generation == 0 {
        return None;
    }
    Some(((generation as u64) << 32) | ((lease_id as u64) << 16) | (slot_1based as u64))
}

fn decode_token(token: u64) -> Result<DecodedToken, i32> {
    if token == 0 {
        return Err(STALE);
    }
    let slot_1based = (token & 0xFFFF) as u16;
    let lease_id = ((token >> 16) & 0xFFFF) as u16;
    let generation = (token >> 32) as u32;
    let slot_idx = slot_1based.checked_sub(1).ok_or(STALE)? as usize;
    if generation == 0 || slot_idx >= MAX_MIRRORS {
        return Err(STALE);
    }
    Ok(DecodedToken {
        slot_idx,
        lease_id,
        generation,
    })
}

fn lookup_slot(slots: &mut [SlotState], decoded: DecodedToken) -> Result<&mut MirrorEntry, i32> {
    let slot = slots.get_mut(decoded.slot_idx).ok_or(STALE)?;
    let entry = slot.entry.as_mut().ok_or(STALE)?;
    let generation_matches = entry.generation == decoded.generation;
    if !generation_matches {
        return Err(STALE);
    }
    Ok(entry)
}

fn span_is_valid<T>(ptr: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return false;
    }
    let Some(bytes) = count.checked_mul(size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a_len != 0 && b_len != 0 && a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

fn check_ptr_read<'a, T>(ptr: *const T) -> Result<&'a T, i32> {
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return Err(MALFORMED);
    }
    if (ptr as usize).checked_add(size_of::<T>()).is_none() {
        return Err(MALFORMED);
    }
    // SAFETY: caller contract checked non-null, aligned, and non-wrapping for size_of::<T>().
    Ok(unsafe { &*ptr })
}

fn check_ptr_write<T>(ptr: *mut T) -> Result<(), i32> {
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return Err(MALFORMED);
    }
    if (ptr as usize).checked_add(size_of::<T>()).is_none() {
        return Err(MALFORMED);
    }
    Ok(())
}

fn validate_header(abi_version: u32, record_size: u32, expected_size: usize) -> Result<(), i32> {
    if abi_version != ABI_VERSION {
        return Err(VERSION_MISMATCH);
    }
    if record_size as usize != expected_size {
        return Err(MALFORMED);
    }
    Ok(())
}

fn validate_backend_struct(ptr: *const BackendV1) -> Result<VerifiedBackend, i32> {
    let raw = check_ptr_read(ptr)?;
    validate_header(raw.abi_version, raw.record_size, size_of::<BackendV1>())?;
    if raw.reserved != 0 {
        return Err(MALFORMED);
    }
    Ok(VerifiedBackend {
        ctx: raw.ctx,
        open_model: raw.open_model.ok_or(MALFORMED)?,
        read_records: raw.read_records.ok_or(MALFORMED)?,
        free_buffer: raw.free_buffer.ok_or(MALFORMED)?,
        write_copy: raw.write_copy.ok_or(MALFORMED)?,
        destroy_model: raw.destroy_model.ok_or(MALFORMED)?,
    })
}

fn validate_utf8_path(ptr: *const u8, len: u64, allow_empty: bool) -> Result<Vec<u8>, i32> {
    if len == 0 {
        return if allow_empty {
            Ok(Vec::new())
        } else {
            Err(MALFORMED)
        };
    }
    if len > MAX_PATH_BYTES as u64 {
        return Err(LIMIT);
    }
    let len_usize = usize::try_from(len).map_err(|_| LIMIT)?;
    if !span_is_valid(ptr, len_usize) {
        return Err(MALFORMED);
    }
    // SAFETY: span_is_valid checked non-null, readable length, and no address wrap.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len_usize) };
    if bytes.contains(&0) {
        return Err(MALFORMED);
    }
    if std::str::from_utf8(bytes).is_err() {
        return Err(MALFORMED);
    }
    Ok(bytes.to_vec())
}

fn resolve_backend(
    reg: &Registry,
    explicit: Option<VerifiedBackend>,
) -> Result<VerifiedBackend, i32> {
    if let Some(b) = explicit {
        return Ok(b);
    }
    reg.default_backend.ok_or(UNAVAILABLE)
}

fn has_slot_capacity(reg: &Registry) -> bool {
    reg.slots
        .iter()
        .any(|s| s.entry.is_none() && s.next_generation != 0)
        || reg.slots.len() < MAX_MIRRORS
}

fn insert_slot(
    reg: &mut Registry,
    sdk_model: u64,
    model_uuid: [u8; 16],
    backend: VerifiedBackend,
) -> Result<(u64, u32), i32> {
    if let Some((idx, slot)) = reg
        .slots
        .iter_mut()
        .enumerate()
        .find(|(_, s)| s.entry.is_none() && s.next_generation != 0)
    {
        let generation = slot.next_generation;
        let next = generation.checked_add(1).unwrap_or(0);
        let token = encode_token(idx, 0, generation).ok_or(LIMIT)?;
        slot.next_generation = next;
        slot.entry = Some(MirrorEntry {
            generation,
            sdk_model,
            model_uuid,
            backend,
            owner_closed: false,
            in_flight: 0,
            next_lease_id: 1,
            leases: BTreeSet::new(),
        });
        return Ok((token, generation));
    }
    if reg.slots.len() >= MAX_MIRRORS {
        return Err(LIMIT);
    }
    let idx = reg.slots.len();
    let generation = 1u32;
    let token = encode_token(idx, 0, generation).ok_or(LIMIT)?;
    reg.slots.push(SlotState {
        next_generation: 2,
        entry: Some(MirrorEntry {
            generation,
            sdk_model,
            model_uuid,
            backend,
            owner_closed: false,
            in_flight: 0,
            next_lease_id: 1,
            leases: BTreeSet::new(),
        }),
    });
    Ok((token, generation))
}

fn release_in_flight(decoded: DecodedToken) -> Option<(VerifiedBackend, u64)> {
    let Ok(mut reg) = registry() else {
        return None;
    };
    let slot = reg.slots.get_mut(decoded.slot_idx)?;
    let entry = slot.entry.as_mut()?;
    if entry.generation != decoded.generation {
        return None;
    }
    entry.in_flight = entry.in_flight.saturating_sub(1);
    if entry.owner_closed && entry.leases.is_empty() && entry.in_flight == 0 {
        let removed = slot.entry.take()?;
        Some((removed.backend, removed.sdk_model))
    } else {
        None
    }
}

struct InFlightGuard {
    decoded: DecodedToken,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Some((backend, sdk_model)) = release_in_flight(self.decoded) {
            // SAFETY: executed outside Rust locks after final lease/in-flight drain.
            unsafe { (backend.destroy_model)(backend.ctx, sdk_model) };
        }
    }
}

fn guarded(body: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(FAILED)
}

fn open_impl(request: *const OpenRequestV1, result: *mut OpenResultV1) -> Result<(), i32> {
    let req = check_ptr_read(request)?;
    check_ptr_write(result)?;
    if ranges_overlap(
        request as usize,
        size_of::<OpenRequestV1>(),
        result as usize,
        size_of::<OpenResultV1>(),
    ) {
        return Err(MALFORMED);
    }
    validate_header(req.abi_version, req.record_size, size_of::<OpenRequestV1>())?;
    if req.reserved != 0 {
        return Err(MALFORMED);
    }
    let path_bytes = validate_utf8_path(req.path, req.path_len, false)?;
    if ranges_overlap(
        req.path as usize,
        path_bytes.len(),
        result as usize,
        size_of::<OpenResultV1>(),
    ) {
        return Err(MALFORMED);
    }
    let explicit_backend = if req.backend.is_null() {
        None
    } else {
        if ranges_overlap(
            req.backend as usize,
            size_of::<BackendV1>(),
            result as usize,
            size_of::<OpenResultV1>(),
        ) {
            return Err(MALFORMED);
        }
        Some(validate_backend_struct(req.backend)?)
    };
    let backend = {
        let reg = registry()?;
        let backend = resolve_backend(&reg, explicit_backend)?;
        if !has_slot_capacity(&reg) {
            return Err(LIMIT);
        }
        backend
    };

    let mut sdk_model: u64 = 0;
    let mut model_uuid = [0u8; 16];
    // SAFETY: path_bytes is live for this call; backend validated non-null callbacks; no Rust lock held.
    let open_rc = unsafe {
        (backend.open_model)(
            backend.ctx,
            path_bytes.as_ptr(),
            path_bytes.len(),
            &mut sdk_model,
            model_uuid.as_mut_ptr(),
        )
    };
    if open_rc != OK {
        return Err(if open_rc > 0 { open_rc } else { FAILED });
    }
    if sdk_model == 0 {
        return Err(FAILED);
    }

    let inserted = {
        let mut reg = registry()?;
        insert_slot(&mut reg, sdk_model, model_uuid, backend)
    };
    let (token, generation) = match inserted {
        Ok(v) => v,
        Err(status) => {
            // SAFETY: slot allocation failed after open_model; destroy orphaned model outside lock.
            unsafe { (backend.destroy_model)(backend.ctx, sdk_model) };
            return Err(status);
        }
    };

    // SAFETY: result validated writable and non-aliased; written only on complete success.
    unsafe {
        *result = OpenResultV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<OpenResultV1>() as u32,
            token,
            generation: u64::from(generation),
            model_uuid,
        };
    }
    Ok(())
}

fn retain_impl(request: *const RetainRequestV1, result: *mut RetainResultV1) -> Result<(), i32> {
    let req = check_ptr_read(request)?;
    check_ptr_write(result)?;
    if ranges_overlap(
        request as usize,
        size_of::<RetainRequestV1>(),
        result as usize,
        size_of::<RetainResultV1>(),
    ) {
        return Err(MALFORMED);
    }
    validate_header(
        req.abi_version,
        req.record_size,
        size_of::<RetainRequestV1>(),
    )?;
    if req.reserved != 0 {
        return Err(MALFORMED);
    }
    let decoded = decode_token(req.owner_token)?;

    let (lease_token, generation) = {
        let mut reg = registry()?;
        let entry = lookup_slot(&mut reg.slots, decoded)?;
        if decoded.lease_id != 0 {
            return Err(MALFORMED);
        }
        if entry.owner_closed {
            return Err(CLOSED);
        }
        if entry.leases.len() >= MAX_LEASES_PER_MIRROR {
            return Err(LIMIT);
        }
        let lease_id = entry.next_lease_id;
        if lease_id == 0 {
            return Err(LIMIT);
        }
        let next_lease = lease_id.checked_add(1).unwrap_or(0);
        let lease_token =
            encode_token(decoded.slot_idx, lease_id, entry.generation).ok_or(LIMIT)?;
        entry.next_lease_id = next_lease;
        entry.leases.insert(lease_id);
        (lease_token, entry.generation)
    };

    // SAFETY: result validated writable and non-aliased; written only on complete success.
    unsafe {
        *result = RetainResultV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<RetainResultV1>() as u32,
            lease_token,
            generation: u64::from(generation),
        };
    }
    Ok(())
}

fn records_impl(request: *const RecordsRequestV1) -> Result<(), i32> {
    let req = check_ptr_read(request)?;
    validate_header(
        req.abi_version,
        req.record_size,
        size_of::<RecordsRequestV1>(),
    )?;
    if req.flags != 0 {
        return Err(MALFORMED);
    }
    check_ptr_write(req.required_len)?;
    if ranges_overlap(
        request as usize,
        size_of::<RecordsRequestV1>(),
        req.required_len as usize,
        size_of::<u64>(),
    ) {
        return Err(MALFORMED);
    }
    let cap_usize = usize::try_from(req.capacity).map_err(|_| LIMIT)?;
    if req.capacity > 0 {
        if !span_is_valid(req.output, cap_usize) {
            return Err(MALFORMED);
        }
        if ranges_overlap(
            req.output as usize,
            cap_usize,
            request as usize,
            size_of::<RecordsRequestV1>(),
        ) || ranges_overlap(
            req.output as usize,
            cap_usize,
            req.required_len as usize,
            size_of::<u64>(),
        ) {
            return Err(MALFORMED);
        }
    }

    let decoded = decode_token(req.token)?;
    let (backend, sdk_model, generation, model_uuid) = {
        let mut reg = registry()?;
        let entry = lookup_slot(&mut reg.slots, decoded)?;
        if decoded.lease_id == 0 {
            if entry.owner_closed {
                return Err(CLOSED);
            }
        } else if !entry.leases.contains(&decoded.lease_id) {
            return Err(STALE);
        }
        entry.in_flight = entry.in_flight.checked_add(1).ok_or(LIMIT)?;
        (
            entry.backend,
            entry.sdk_model,
            entry.generation,
            entry.model_uuid,
        )
    };
    let _in_flight = InFlightGuard { decoded };

    let mut raw_ptr: *const u8 = std::ptr::null();
    let mut raw_len: usize = 0;
    let mut buf_handle: u64 = 0;
    // SAFETY: backend validated non-null; no Rust lock held while reading SDK records.
    let rc = unsafe {
        (backend.read_records)(
            backend.ctx,
            sdk_model,
            &mut raw_ptr,
            &mut raw_len,
            &mut buf_handle,
        )
    };
    struct BufferGuard {
        backend: VerifiedBackend,
        handle: u64,
    }
    impl Drop for BufferGuard {
        fn drop(&mut self) {
            if self.handle != 0 {
                // SAFETY: freeing buffer returned by backend.read_records outside Rust lock.
                unsafe { (self.backend.free_buffer)(self.backend.ctx, self.handle) };
            }
        }
    }
    let _buf_guard = BufferGuard {
        backend,
        handle: buf_handle,
    };

    if rc != OK {
        return Err(if rc > 0 && rc != CAPACITY { rc } else { FAILED });
    }
    if raw_len == 0 || raw_len > MAX_RECORD_BYTES || !span_is_valid(raw_ptr, raw_len) {
        return Err(FAILED);
    }
    // SAFETY: raw_ptr/raw_len validated non-null and within bounds for the lifetime of _buf_guard.
    let stream = unsafe { std::slice::from_raw_parts(raw_ptr, raw_len) };
    let parsed = crate::parse(stream).map_err(|_| FAILED)?;
    let record_count = parsed
        .document
        .len()
        .checked_add(parsed.layers.len())
        .and_then(|n| n.checked_add(parsed.dimstyles.len()))
        .and_then(|n| n.checked_add(parsed.components.len()))
        .and_then(|n| n.checked_add(parsed.plugins.len()))
        .and_then(|n| n.checked_add(parsed.objects.len()))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(LIMIT)?;
    let object_count = u32::try_from(parsed.objects.len()).map_err(|_| LIMIT)?;

    let required = RECORDS_HEADER_SIZE
        .checked_add(stream.len())
        .filter(|n| *n <= MAX_RECORD_BYTES)
        .ok_or(LIMIT)?;
    let required_u64 = required as u64;
    if req.capacity < required_u64 {
        // SAFETY: required_len validated writable; output buffer left completely untouched.
        unsafe { *req.required_len = required_u64 };
        return Err(CAPACITY);
    }

    let stream_sha256: [u8; 32] = Sha256::digest(stream).into();
    let header = RecordsHeaderV1 {
        abi_version: ABI_VERSION,
        record_size: RECORDS_HEADER_SIZE as u32,
        token: req.token,
        generation: u64::from(generation),
        record_count,
        object_count,
        stream_len: stream.len() as u64,
        stream_sha256,
        model_uuid,
    };

    // SAFETY: req.output is non-null, writable for cap_usize >= required bytes (even if
    // uninitialized, e.g. malloc), and non-overlapping with request/required_len;
    // stream is initialized and non-overlapping with caller output. Avoid forming &mut [u8]
    // over potentially uninitialized output memory.
    unsafe {
        let header_bytes = std::slice::from_raw_parts(
            (&header as *const RecordsHeaderV1).cast::<u8>(),
            RECORDS_HEADER_SIZE,
        );
        std::ptr::copy_nonoverlapping(header_bytes.as_ptr(), req.output, RECORDS_HEADER_SIZE);
        std::ptr::copy_nonoverlapping(
            stream.as_ptr(),
            req.output.add(RECORDS_HEADER_SIZE),
            stream.len(),
        );
        *req.required_len = required_u64;
    }
    Ok(())
}

fn write_copy_impl(request: *const WriteCopyRequestV1) -> Result<(), i32> {
    let req = check_ptr_read(request)?;
    validate_header(
        req.abi_version,
        req.record_size,
        size_of::<WriteCopyRequestV1>(),
    )?;
    if req.reserved != 0 {
        return Err(MALFORMED);
    }
    let path_bytes = validate_utf8_path(req.path, req.path_len, false)?;
    let archive_bytes = validate_utf8_path(req.archive_path, req.archive_path_len, true)?;

    let decoded = decode_token(req.token)?;
    let (backend, sdk_model) = {
        let mut reg = registry()?;
        let entry = lookup_slot(&mut reg.slots, decoded)?;
        if decoded.lease_id != 0 {
            return Err(MALFORMED);
        }
        if entry.owner_closed {
            return Err(CLOSED);
        }
        entry.in_flight = entry.in_flight.checked_add(1).ok_or(LIMIT)?;
        (entry.backend, entry.sdk_model)
    };
    let _in_flight = InFlightGuard { decoded };

    let archive_ptr = if archive_bytes.is_empty() {
        std::ptr::null()
    } else {
        archive_bytes.as_ptr()
    };
    // SAFETY: path_bytes/archive_bytes valid for this call; no Rust lock held.
    let rc = unsafe {
        (backend.write_copy)(
            backend.ctx,
            sdk_model,
            path_bytes.as_ptr(),
            path_bytes.len(),
            archive_ptr,
            archive_bytes.len(),
        )
    };
    if rc != OK {
        return Err(if rc > 0 && rc != CAPACITY { rc } else { FAILED });
    }
    Ok(())
}

fn close_impl(token: u64) -> Result<(), i32> {
    let decoded = decode_token(token)?;
    let drain: Option<(VerifiedBackend, u64)> = {
        let mut reg = registry()?;
        let entry = lookup_slot(&mut reg.slots, decoded)?;
        if decoded.lease_id == 0 {
            entry.owner_closed = true;
            if !entry.leases.is_empty() || entry.in_flight > 0 {
                return Err(BUSY);
            }
            let removed = reg
                .slots
                .get_mut(decoded.slot_idx)
                .and_then(|s| s.entry.take())
                .ok_or(STALE)?;
            Some((removed.backend, removed.sdk_model))
        } else {
            if !entry.leases.remove(&decoded.lease_id) {
                return Err(STALE);
            }
            if entry.owner_closed && entry.leases.is_empty() && entry.in_flight == 0 {
                let removed = reg
                    .slots
                    .get_mut(decoded.slot_idx)
                    .and_then(|s| s.entry.take())
                    .ok_or(STALE)?;
                Some((removed.backend, removed.sdk_model))
            } else {
                None
            }
        }
    };
    if let Some((backend, sdk_model)) = drain {
        // SAFETY: executed outside Rust locks after final lease/in-flight drain.
        unsafe { (backend.destroy_model)(backend.ctx, sdk_model) };
    }
    Ok(())
}

/// Open an owned mirror handle via the configured or default SDK backend.
///
/// # Safety
/// `request` must be non-null, aligned, and initialized; `result` must be non-null,
/// aligned, writable, and non-overlapping with `request`, `request.path`, and
/// `request.backend`. `request.path` must point to `request.path_len` readable,
/// initialized bytes for the duration of the call. If `request.backend` is non-null,
/// it must point to an initialized `BackendV1` whose callback code and `ctx`
/// remain valid and thread-safe until the mirror's final `destroy_model` completes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_owned_mirror_facade_open_v1(
    request: *const OpenRequestV1,
    result: *mut OpenResultV1,
) -> i32 {
    guarded(|| match open_impl(request, result) {
        Ok(()) => OK,
        Err(status) => status,
    })
}

/// Acquire a read-lease token from a live, unclosed owner token.
///
/// # Safety
/// `request` must be non-null, aligned, and initialized; `result` must be non-null,
/// aligned, writable, and non-overlapping with `request`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_owned_mirror_facade_retain_v1(
    request: *const RetainRequestV1,
    result: *mut RetainResultV1,
) -> i32 {
    guarded(|| match retain_impl(request, result) {
        Ok(()) => OK,
        Err(status) => status,
    })
}

/// Read the immutable `RecordsHeaderV1` + `NWMRC01` stream into caller-owned
/// memory using capacity/query-required-length semantics.
///
/// # Safety
/// `request` must be non-null, aligned, and initialized; `request.required_len`
/// must be non-null, aligned, writable, and non-overlapping with `request` and
/// `request.output`. When `request.capacity > 0`, `request.output` must point to
/// `request.capacity` writable bytes (initialized or uninitialized) and must not
/// alias `request` or `request.required_len`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_owned_mirror_facade_records_v1(
    request: *const RecordsRequestV1,
) -> i32 {
    guarded(|| match records_impl(request) {
        Ok(()) => OK,
        Err(status) => status,
    })
}

/// Write a private copy of the mirror to `path` without mutating the source
/// model's revision history, properties, or records.
///
/// # Safety
/// `request` must be non-null, aligned, and initialized; `request.path` must point
/// to `request.path_len` readable bytes and, when `request.archive_path_len > 0`,
/// `request.archive_path` must point to `request.archive_path_len` readable bytes
/// for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn narwhal_owned_mirror_facade_write_copy_v1(
    request: *const WriteCopyRequestV1,
) -> i32 {
    guarded(|| match write_copy_impl(request) {
        Ok(()) => OK,
        Err(status) => status,
    })
}

/// Close an owner token (initiating close-and-drain; returns `BUSY` while read
/// leases or in-flight calls remain) or release a read-lease token (draining and
/// freeing the model once the owner is closed and no leases/calls remain).
#[no_mangle]
pub extern "C" fn narwhal_owned_mirror_facade_close_v1(token: u64) -> i32 {
    guarded(|| match close_impl(token) {
        Ok(()) => OK,
        Err(status) => status,
    })
}

/// Internal SDK glue registration for the C++ openNURBS backend.
///
/// # Safety
/// `backend` may be null to clear the default backend, or must point to an
/// initialized `BackendV1` (copied during this call) whose callback code and
/// `ctx` remain valid and thread-safe for the lifetime of any mirrors opened
/// against it through their final `destroy_model` drain.
#[no_mangle]
pub unsafe extern "C" fn nwm_owned_mirror_register_backend(backend: *const BackendV1) -> i32 {
    guarded(|| {
        let verified = if backend.is_null() {
            None
        } else {
            match validate_backend_struct(backend) {
                Ok(b) => Some(b),
                Err(status) => return status,
            }
        };
        let Ok(mut reg) = registry() else {
            return FAILED;
        };
        reg.default_backend = verified;
        OK
    })
}

/// Internal C++ glue helper: resolve the SDK model handle for a live, unclosed
/// owner token or active read-lease token without returning raw pointers.
///
/// # Safety
/// `out_sdk_model` must be non-null and writable.
#[no_mangle]
pub unsafe extern "C" fn nwm_owned_mirror_sdk_model_for_token(
    token: u64,
    out_sdk_model: *mut u64,
) -> i32 {
    guarded(|| {
        if check_ptr_write(out_sdk_model).is_err() {
            return MALFORMED;
        }
        let decoded = match decode_token(token) {
            Ok(d) => d,
            Err(status) => return status,
        };
        let Ok(mut reg) = registry() else {
            return FAILED;
        };
        let entry = match lookup_slot(&mut reg.slots, decoded) {
            Ok(e) => e,
            Err(status) => return status,
        };
        if decoded.lease_id == 0 {
            if entry.owner_closed {
                return CLOSED;
            }
        } else if !entry.leases.contains(&decoded.lease_id) {
            return STALE;
        }
        // SAFETY: out_sdk_model validated writable above.
        unsafe { *out_sdk_model = entry.sdk_model };
        OK
    })
}

// ---------------------------------------------------------------- Safe Rust Wrapper

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacadeStatus {
    Malformed,
    VersionMismatch,
    Capacity,
    Stale,
    Busy,
    Failed,
    Closed,
    Limit,
    Unavailable,
    Unknown(i32),
}

impl FacadeStatus {
    pub fn from_code(code: i32) -> Self {
        match code {
            MALFORMED => Self::Malformed,
            VERSION_MISMATCH => Self::VersionMismatch,
            CAPACITY => Self::Capacity,
            STALE => Self::Stale,
            BUSY => Self::Busy,
            FAILED => Self::Failed,
            CLOSED => Self::Closed,
            LIMIT => Self::Limit,
            UNAVAILABLE => Self::Unavailable,
            other => Self::Unknown(other),
        }
    }

    pub fn code(self) -> i32 {
        match self {
            Self::Malformed => MALFORMED,
            Self::VersionMismatch => VERSION_MISMATCH,
            Self::Capacity => CAPACITY,
            Self::Stale => STALE,
            Self::Busy => BUSY,
            Self::Failed => FAILED,
            Self::Closed => CLOSED,
            Self::Limit => LIMIT,
            Self::Unavailable => UNAVAILABLE,
            Self::Unknown(c) => c,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorRecords {
    pub header: RecordsHeaderV1,
    pub stream: Vec<u8>,
}

/// Safe Rust wrapper around the C ABI v1 owned mirror facade.
pub struct OwnedMirrorFacade {
    backend: Option<BackendV1>,
}

impl Default for OwnedMirrorFacade {
    fn default() -> Self {
        Self::new()
    }
}

impl OwnedMirrorFacade {
    /// Use the registered default C++ SDK backend.
    pub fn new() -> Self {
        Self { backend: None }
    }

    /// Use an explicit caller-supplied C ABI v1 backend.
    ///
    /// # Safety
    /// All callback pointers and `ctx` inside `backend` must remain valid and
    /// thread-safe until every `MirrorHandle` and `MirrorLease` opened from
    /// this facade has fully drained (including final `destroy_model`).
    pub unsafe fn with_backend(backend: BackendV1) -> Self {
        Self {
            backend: Some(backend),
        }
    }

    pub fn open(&self, path: &str) -> Result<MirrorHandle, FacadeStatus> {
        let path_bytes = path.as_bytes();
        let req = OpenRequestV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<OpenRequestV1>() as u32,
            path: path_bytes.as_ptr(),
            path_len: path_bytes.len() as u64,
            backend: self
                .backend
                .as_ref()
                .map_or(std::ptr::null(), std::ptr::from_ref),
            reserved: 0,
        };
        let mut res = OpenResultV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<OpenResultV1>() as u32,
            token: 0,
            generation: 0,
            model_uuid: [0; 16],
        };
        // SAFETY: req, path_bytes, and res are live locals for the duration of the call.
        let rc = unsafe { narwhal_owned_mirror_facade_open_v1(&req, &mut res) };
        if rc != OK {
            return Err(FacadeStatus::from_code(rc));
        }
        Ok(MirrorHandle {
            token: res.token,
            generation: res.generation,
            model_uuid: res.model_uuid,
            closed: false,
        })
    }
}

pub struct MirrorHandle {
    token: u64,
    generation: u64,
    model_uuid: [u8; 16],
    closed: bool,
}

impl MirrorHandle {
    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn model_uuid(&self) -> [u8; 16] {
        self.model_uuid
    }

    pub fn retain(&self) -> Result<MirrorLease, FacadeStatus> {
        let req = RetainRequestV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<RetainRequestV1>() as u32,
            owner_token: self.token,
            reserved: 0,
        };
        let mut res = RetainResultV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<RetainResultV1>() as u32,
            lease_token: 0,
            generation: 0,
        };
        // SAFETY: req and res are live locals.
        let rc = unsafe { narwhal_owned_mirror_facade_retain_v1(&req, &mut res) };
        if rc != OK {
            return Err(FacadeStatus::from_code(rc));
        }
        Ok(MirrorLease {
            token: res.lease_token,
            generation: res.generation,
            released: false,
        })
    }

    pub fn records(&self) -> Result<MirrorRecords, FacadeStatus> {
        read_records_safe(self.token)
    }

    pub fn write_copy(&self, path: &str, archive_path: Option<&str>) -> Result<(), FacadeStatus> {
        let path_bytes = path.as_bytes();
        let archive_bytes = archive_path.map(str::as_bytes).unwrap_or(&[]);
        let req = WriteCopyRequestV1 {
            abi_version: ABI_VERSION,
            record_size: size_of::<WriteCopyRequestV1>() as u32,
            token: self.token,
            path: path_bytes.as_ptr(),
            path_len: path_bytes.len() as u64,
            archive_path: if archive_bytes.is_empty() {
                std::ptr::null()
            } else {
                archive_bytes.as_ptr()
            },
            archive_path_len: archive_bytes.len() as u64,
            reserved: 0,
        };
        // SAFETY: req and borrowed slices are live for this call.
        let rc = unsafe { narwhal_owned_mirror_facade_write_copy_v1(&req) };
        if rc == OK {
            Ok(())
        } else {
            Err(FacadeStatus::from_code(rc))
        }
    }

    /// Initiate owner close. Returns `Ok(())` once drained, or
    /// `Err(FacadeStatus::Busy)` if active read leases keep the mirror alive
    /// until the final lease releases.
    pub fn close(&mut self) -> Result<(), FacadeStatus> {
        if self.closed {
            return Err(FacadeStatus::Stale);
        }
        let rc = narwhal_owned_mirror_facade_close_v1(self.token);
        if rc == OK || rc == BUSY || rc == STALE {
            self.closed = true;
        }
        if rc == OK {
            Ok(())
        } else {
            Err(FacadeStatus::from_code(rc))
        }
    }
}

impl Drop for MirrorHandle {
    fn drop(&mut self) {
        if !self.closed {
            let _ = narwhal_owned_mirror_facade_close_v1(self.token);
            self.closed = true;
        }
    }
}

pub struct MirrorLease {
    token: u64,
    generation: u64,
    released: bool,
}

impl MirrorLease {
    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn records(&self) -> Result<MirrorRecords, FacadeStatus> {
        read_records_safe(self.token)
    }

    pub fn close(mut self) -> Result<(), FacadeStatus> {
        self.released = true;
        let rc = narwhal_owned_mirror_facade_close_v1(self.token);
        if rc == OK {
            Ok(())
        } else {
            Err(FacadeStatus::from_code(rc))
        }
    }
}

impl Drop for MirrorLease {
    fn drop(&mut self) {
        if !self.released {
            let _ = narwhal_owned_mirror_facade_close_v1(self.token);
            self.released = true;
        }
    }
}

fn read_records_safe(token: u64) -> Result<MirrorRecords, FacadeStatus> {
    let mut required: u64 = 0;
    let query = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token,
        flags: 0,
        output: std::ptr::null_mut(),
        capacity: 0,
        required_len: &mut required,
    };
    // SAFETY: query and required are live locals; output is null with capacity 0.
    let rc = unsafe { narwhal_owned_mirror_facade_records_v1(&query) };
    if rc != CAPACITY {
        return Err(FacadeStatus::from_code(rc));
    }
    let total = usize::try_from(required).map_err(|_| FacadeStatus::Limit)?;
    if total < RECORDS_HEADER_SIZE {
        return Err(FacadeStatus::Failed);
    }
    let mut buf = vec![0u8; total];
    let mut written: u64 = 0;
    let fill = RecordsRequestV1 {
        abi_version: ABI_VERSION,
        record_size: size_of::<RecordsRequestV1>() as u32,
        token,
        flags: 0,
        output: buf.as_mut_ptr(),
        capacity: buf.len() as u64,
        required_len: &mut written,
    };
    // SAFETY: fill, buf, and written are live locals with exact required capacity.
    let rc = unsafe { narwhal_owned_mirror_facade_records_v1(&fill) };
    if rc != OK {
        return Err(FacadeStatus::from_code(rc));
    }
    let written_usize = usize::try_from(written).map_err(|_| FacadeStatus::Limit)?;
    if written_usize < RECORDS_HEADER_SIZE || written_usize > buf.len() {
        return Err(FacadeStatus::Failed);
    }
    let mut header = RecordsHeaderV1 {
        abi_version: 0,
        record_size: 0,
        token: 0,
        generation: 0,
        record_count: 0,
        object_count: 0,
        stream_len: 0,
        stream_sha256: [0; 32],
        model_uuid: [0; 16],
    };
    // SAFETY: buf[..RECORDS_HEADER_SIZE] is initialized and header is plain POD #[repr(C)].
    unsafe {
        std::ptr::copy_nonoverlapping(
            buf.as_ptr(),
            (&mut header as *mut RecordsHeaderV1).cast::<u8>(),
            RECORDS_HEADER_SIZE,
        );
    }
    let stream = buf
        .get(RECORDS_HEADER_SIZE..written_usize)
        .ok_or(FacadeStatus::Failed)?
        .to_vec();
    Ok(MirrorRecords { header, stream })
}
