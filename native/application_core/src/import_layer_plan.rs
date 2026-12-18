//! Operation-local import layer resolution and insertion plans (#683, OURS policy).
//!
//! Computes an immutable, whole-plan layer resolution and creation plan from
//! caller-supplied owned existing layer records and imported layer requests,
//! without any long-lived cache or fallback map. Existing duplicate layer names
//! retain their first occurrence; new layer names are scheduled once in
//! first-seen order with their first-seen RGBA color and sequential SDK
//! insertion indices starting at `next_index`.

use crate::master_store;
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

pub const ABI_VERSION: u32 = 1;

pub const OK: i32 = master_store::OK;
pub const ABSENT: i32 = master_store::ABSENT;
pub const INVALID: i32 = master_store::INVALID;
pub const LIMIT: i32 = master_store::LIMIT;
pub const PANIC: i32 = master_store::PANIC;
pub const POISONED: i32 = master_store::POISONED;
/// `release_v1` observed an active read lease; closing was initiated, retain and retry.
pub const BUSY: i32 = 15;

pub const EXISTING_FLAG_HAS_UUID: u32 = 1;

pub const EXISTING_PREFIX_SIZE: usize = 40;
pub const REQUEST_PREFIX_SIZE: usize = 24;

pub const PLAN_HEADER_SIZE: usize = 40;
pub const CREATE_PREFIX_SIZE: usize = 40;
pub const RESOLVE_RECORD_SIZE: usize = 48;

pub const KIND_CREATE: u32 = 1;
pub const KIND_RESOLVE_EXISTING: u32 = 2;
pub const KIND_RESOLVE_CREATE: u32 = 3;

// OURS: admission bounds for this plan API.
pub const MAX_PLANS: usize = 4096;
pub const MAX_EXISTING_LAYERS: u64 = 100_000;
pub const MAX_REQUESTS: u64 = 1_000_000;
pub const MAX_NAME_BYTES: usize = 4096;
pub const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_PLAN_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_TOTAL_PLAN_BYTES: u64 = 512 * 1024 * 1024;

#[repr(C)]
pub struct ImportLayerPlanPrepareV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub next_index: u32,
    pub flags: u32,
    pub existing_layers: *const u8,
    pub existing_count: u64,
    pub existing_byte_len: u64,
    pub requests: *const u8,
    pub request_count: u64,
    pub request_byte_len: u64,
}

// SAFETY: plain data descriptors; raw pointers are validated and copied during
// `prepare_v1` only and never retained.
unsafe impl Send for ImportLayerPlanPrepareV1 {}
unsafe impl Sync for ImportLayerPlanPrepareV1 {}

const PREPARE_SIZE: u32 = std::mem::size_of::<ImportLayerPlanPrepareV1>() as u32;

struct Plan {
    bytes: Arc<[u8]>,
    active_leases: Arc<AtomicUsize>,
    closing: bool,
}

struct PlanStore {
    next_token: u64,
    total_bytes: u64,
    active_reservations: usize,
    plans: HashMap<u64, Plan>,
}

static PLANS: OnceLock<Mutex<PlanStore>> = OnceLock::new();

fn plans() -> Result<std::sync::MutexGuard<'static, PlanStore>, i32> {
    PLANS
        .get_or_init(|| {
            Mutex::new(PlanStore {
                next_token: 1,
                total_bytes: 0,
                active_reservations: 0,
                plans: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

struct LeaseGuard(Arc<AtomicUsize>);

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ReservationGuard {
    reserved_bytes: u64,
    committed: bool,
}

impl ReservationGuard {
    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        if !self.committed
            && let Ok(mut store) = plans()
        {
            store.active_reservations = store.active_reservations.saturating_sub(1);
            store.total_bytes = store.total_bytes.saturating_sub(self.reserved_bytes);
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], i32> {
        let end = self.offset.checked_add(len).ok_or(INVALID)?;
        let slice = self.bytes.get(self.offset..end).ok_or(INVALID)?;
        self.offset = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, i32> {
        let bytes = self.take(4)?;
        let arr: [u8; 4] = bytes.try_into().map_err(|_| INVALID)?;
        Ok(u32::from_le_bytes(arr))
    }

    fn u64(&mut self) -> Result<u64, i32> {
        let bytes = self.take(8)?;
        let arr: [u8; 8] = bytes.try_into().map_err(|_| INVALID)?;
        Ok(u64::from_le_bytes(arr))
    }

    fn bytes4(&mut self) -> Result<[u8; 4], i32> {
        let bytes = self.take(4)?;
        bytes.try_into().map_err(|_| INVALID)
    }

    fn bytes16(&mut self) -> Result<[u8; 16], i32> {
        let bytes = self.take(16)?;
        bytes.try_into().map_err(|_| INVALID)
    }

    fn is_eof(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn span_is_valid(pointer: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if pointer.is_null() || len > isize::MAX as usize {
        return false;
    }
    (pointer as usize).checked_add(len).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    if first_len == 0 || second_len == 0 {
        return false;
    }
    let Some(first_end) = first.checked_add(first_len) else {
        return true;
    };
    let Some(second_end) = second.checked_add(second_len) else {
        return true;
    };
    first < second_end && second < first_end
}

fn validate_buffer_len(
    count: u64,
    byte_len: u64,
    max_count: u64,
    min_record_size: usize,
) -> Result<usize, i32> {
    if count > max_count || byte_len > MAX_INPUT_BYTES {
        return Err(LIMIT);
    }
    let min_bytes = count.checked_mul(min_record_size as u64).ok_or(LIMIT)?;
    if count == 0 && byte_len != 0 {
        return Err(INVALID);
    }
    if byte_len < min_bytes {
        return Err(INVALID);
    }
    usize::try_from(byte_len).map_err(|_| LIMIT)
}

struct CreateEntry<'a> {
    create_token: u64,
    target_index: u32,
    color_rgba: [u8; 4],
    name: &'a str,
}

enum ResolveEntry {
    Existing {
        ordinal: u64,
        index: u32,
        uuid: [u8; 16],
    },
    Create {
        ordinal: u64,
        create_token: u64,
        target_index: u32,
    },
}

fn decode_name<'a>(
    reader: &mut Reader<'a>,
    rec_size: u32,
    prefix_size: usize,
    allow_empty: bool,
) -> Result<&'a str, i32> {
    let name_len = reader.u64()?;
    if !allow_empty && name_len == 0 {
        return Err(INVALID);
    }
    if name_len > MAX_NAME_BYTES as u64 {
        return Err(LIMIT);
    }
    let expected_size = (prefix_size as u64).checked_add(name_len).ok_or(LIMIT)?;
    if expected_size != rec_size as u64 {
        return Err(INVALID);
    }
    let name_len_usize = usize::try_from(name_len).map_err(|_| LIMIT)?;
    let name_bytes = reader.take(name_len_usize)?;
    if name_bytes.contains(&0) {
        return Err(INVALID);
    }
    std::str::from_utf8(name_bytes).map_err(|_| INVALID)
}

fn build_plan_bytes(
    next_index: u32,
    existing_count: u64,
    existing_bytes: &[u8],
    request_count: u64,
    request_bytes: &[u8],
) -> Result<Vec<u8>, i32> {
    let existing_cap = usize::try_from(existing_count).map_err(|_| LIMIT)?;
    let request_cap = usize::try_from(request_count).map_err(|_| LIMIT)?;

    let mut seen_indices: HashSet<u32> = HashSet::with_capacity(existing_cap);
    let mut existing_by_name: HashMap<&str, (u32, [u8; 16])> = HashMap::with_capacity(existing_cap);

    let mut ex_reader = Reader::new(existing_bytes);
    for _ in 0..existing_count {
        let abi = ex_reader.u32()?;
        let rec_size = ex_reader.u32()?;
        if abi != ABI_VERSION || (rec_size as usize) < EXISTING_PREFIX_SIZE {
            return Err(INVALID);
        }
        let layer_index = ex_reader.u32()?;
        if layer_index >= next_index || !seen_indices.insert(layer_index) {
            return Err(INVALID);
        }
        let flags = ex_reader.u32()?;
        if (flags & !EXISTING_FLAG_HAS_UUID) != 0 {
            return Err(INVALID);
        }
        let uuid = ex_reader.bytes16()?;
        if (flags & EXISTING_FLAG_HAS_UUID) != 0 {
            if uuid == [0u8; 16] {
                return Err(INVALID);
            }
        } else if uuid != [0u8; 16] {
            return Err(INVALID);
        }
        let name = decode_name(&mut ex_reader, rec_size, EXISTING_PREFIX_SIZE, true)?;
        // First duplicate table entry wins; never overwrite an earlier index.
        existing_by_name.entry(name).or_insert((layer_index, uuid));
    }
    if !ex_reader.is_eof() {
        return Err(INVALID);
    }

    let mut creates: Vec<CreateEntry<'_>> = Vec::new();
    let mut created_by_name: HashMap<&str, (u64, u32)> = HashMap::new();
    let mut resolves: Vec<ResolveEntry> = Vec::with_capacity(request_cap);
    let mut next_target = next_index;
    let mut next_create_token: u64 = 1;

    let mut req_reader = Reader::new(request_bytes);
    for ordinal in 0..request_count {
        let abi = req_reader.u32()?;
        let rec_size = req_reader.u32()?;
        if abi != ABI_VERSION || (rec_size as usize) < REQUEST_PREFIX_SIZE {
            return Err(INVALID);
        }
        let color_rgba = req_reader.bytes4()?;
        let flags = req_reader.u32()?;
        if flags != 0 {
            return Err(INVALID);
        }
        let name = decode_name(&mut req_reader, rec_size, REQUEST_PREFIX_SIZE, false)?;
        if let Some(&(existing_idx, uuid)) = existing_by_name.get(name) {
            resolves.push(ResolveEntry::Existing {
                ordinal,
                index: existing_idx,
                uuid,
            });
        } else if let Some(&(create_token, target_index)) = created_by_name.get(name) {
            resolves.push(ResolveEntry::Create {
                ordinal,
                create_token,
                target_index,
            });
        } else {
            let target_index = next_target;
            next_target = next_target.checked_add(1).ok_or(LIMIT)?;
            let create_token = next_create_token;
            next_create_token = next_create_token.checked_add(1).ok_or(LIMIT)?;
            creates.push(CreateEntry {
                create_token,
                target_index,
                color_rgba,
                name,
            });
            created_by_name.insert(name, (create_token, target_index));
            resolves.push(ResolveEntry::Create {
                ordinal,
                create_token,
                target_index,
            });
        }
    }
    if !req_reader.is_eof() {
        return Err(INVALID);
    }

    let mut create_bytes: u64 = 0;
    for entry in &creates {
        let record_bytes = (CREATE_PREFIX_SIZE as u64)
            .checked_add(entry.name.len() as u64)
            .ok_or(LIMIT)?;
        if record_bytes > u32::MAX as u64 {
            return Err(LIMIT);
        }
        create_bytes = create_bytes.checked_add(record_bytes).ok_or(LIMIT)?;
    }
    let resolve_bytes = (resolves.len() as u64)
        .checked_mul(RESOLVE_RECORD_SIZE as u64)
        .ok_or(LIMIT)?;
    let total_bytes = (PLAN_HEADER_SIZE as u64)
        .checked_add(create_bytes)
        .and_then(|n| n.checked_add(resolve_bytes))
        .filter(|n| *n <= MAX_PLAN_BYTES)
        .ok_or(LIMIT)?;
    let total_usize = usize::try_from(total_bytes).map_err(|_| LIMIT)?;

    let mut out = Vec::with_capacity(total_usize);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, PLAN_HEADER_SIZE as u32);
    // Token placeholder; patched once a slot/token is admitted under PLANS.
    put_u64(&mut out, 0);
    put_u32(&mut out, next_index);
    put_u32(&mut out, next_target);
    put_u64(&mut out, creates.len() as u64);
    put_u64(&mut out, resolves.len() as u64);
    debug_assert_eq!(out.len(), PLAN_HEADER_SIZE);

    for entry in &creates {
        let rec_size = (CREATE_PREFIX_SIZE + entry.name.len()) as u32;
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, rec_size);
        put_u32(&mut out, KIND_CREATE);
        put_u32(&mut out, entry.target_index);
        put_u64(&mut out, entry.create_token);
        out.extend_from_slice(&entry.color_rgba);
        put_u32(&mut out, 0);
        put_u64(&mut out, entry.name.len() as u64);
        out.extend_from_slice(entry.name.as_bytes());
    }

    for entry in &resolves {
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, RESOLVE_RECORD_SIZE as u32);
        match *entry {
            ResolveEntry::Existing {
                ordinal,
                index,
                uuid,
            } => {
                put_u32(&mut out, KIND_RESOLVE_EXISTING);
                put_u32(&mut out, index);
                put_u64(&mut out, 0);
                put_u64(&mut out, ordinal);
                out.extend_from_slice(&uuid);
            }
            ResolveEntry::Create {
                ordinal,
                create_token,
                target_index,
            } => {
                put_u32(&mut out, KIND_RESOLVE_CREATE);
                put_u32(&mut out, target_index);
                put_u64(&mut out, create_token);
                put_u64(&mut out, ordinal);
                out.extend_from_slice(&[0u8; 16]);
            }
        }
    }
    debug_assert_eq!(out.len(), total_usize);
    Ok(out)
}

fn prepare_inner(
    request: &ImportLayerPlanPrepareV1,
    existing_bytes: &[u8],
    request_bytes: &[u8],
) -> Result<u64, i32> {
    // Parse, resolve, and serialize outside the shared PLANS mutex so
    // unrelated reads/releases are not blocked by large plan builds.
    let mut bytes = build_plan_bytes(
        request.next_index,
        request.existing_count,
        existing_bytes,
        request.request_count,
        request_bytes,
    )?;
    let byte_len = bytes.len() as u64;

    let (token, mut guard) = {
        let mut store = plans()?;
        let live_and_reserved = store
            .plans
            .len()
            .checked_add(store.active_reservations)
            .ok_or(LIMIT)?;
        if live_and_reserved >= MAX_PLANS {
            return Err(LIMIT);
        }
        let next_total = store
            .total_bytes
            .checked_add(byte_len)
            .filter(|n| *n <= MAX_TOTAL_PLAN_BYTES)
            .ok_or(LIMIT)?;
        let mut token = store.next_token;
        while token == 0 || store.plans.contains_key(&token) {
            token = token.checked_add(1).ok_or(LIMIT)?;
        }
        store.next_token = token.checked_add(1).ok_or(LIMIT)?;
        store.total_bytes = next_total;
        store.active_reservations = live_and_reserved - store.plans.len() + 1;
        (
            token,
            ReservationGuard {
                reserved_bytes: byte_len,
                committed: false,
            },
        )
    };

    let token_slot = bytes.get_mut(8..16).ok_or(INVALID)?;
    token_slot.copy_from_slice(&token.to_le_bytes());
    let shared_bytes: Arc<[u8]> = Arc::from(bytes);

    let mut store = plans()?;
    store.active_reservations = store.active_reservations.saturating_sub(1);
    store.plans.insert(
        token,
        Plan {
            bytes: shared_bytes,
            active_leases: Arc::new(AtomicUsize::new(0)),
            closing: false,
        },
    );
    guard.commit();
    Ok(token)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_import_layer_plan_abi() -> u32 {
    ABI_VERSION
}

/// Validate inputs, admit the whole layer resolution/insertion plan, and
/// publish a nonzero plan token to `*token`. On any failure `*token` is
/// untouched and no plan is retained.
///
/// # Safety
/// Null, misaligned, overlapping, or address-space-wrapping descriptors are
/// deterministically rejected with `INVALID` before accessing caller buffers or
/// writing `*token`. For descriptors that pass those checks:
/// - `request` must address one live, initialized `ImportLayerPlanPrepareV1`
///   kept unchanged for the duration of this call;
/// - every nonempty `existing_layers` (`existing_byte_len` bytes) and
///   `requests` (`request_byte_len` bytes) span must reference live,
///   initialized memory kept unchanged for the duration of this call;
/// - `token` must address one aligned `u64` (may be uninitialized) with
///   exclusive writable access while this function writes to it.
///
/// No caller pointer is retained after return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_layer_plan_prepare_v1(
    request: *const ImportLayerPlanPrepareV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<ImportLayerPlanPrepareV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    let request_addr = request as usize;
    let token_addr = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if request_addr.checked_add(PREPARE_SIZE as usize).is_none()
        || token_addr.checked_add(token_len).is_none()
    {
        return INVALID;
    }
    if ranges_overlap(token_addr, token_len, request_addr, PREPARE_SIZE as usize) {
        return INVALID;
    }
    // Read ABI metadata before trusting the full struct layout.
    // SAFETY: non-null, non-overlapping, and bounds-checked above.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != PREPARE_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, bounds-checked, and matching record_size.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 {
        return INVALID;
    }
    let existing_len = match validate_buffer_len(
        req.existing_count,
        req.existing_byte_len,
        MAX_EXISTING_LAYERS,
        EXISTING_PREFIX_SIZE,
    ) {
        Ok(len) => len,
        Err(status) => return status,
    };
    let request_len = match validate_buffer_len(
        req.request_count,
        req.request_byte_len,
        MAX_REQUESTS,
        REQUEST_PREFIX_SIZE,
    ) {
        Ok(len) => len,
        Err(status) => return status,
    };
    if !span_is_valid(req.existing_layers, existing_len)
        || !span_is_valid(req.requests, request_len)
    {
        return INVALID;
    }
    if ranges_overlap(
        token_addr,
        token_len,
        req.existing_layers as usize,
        existing_len,
    ) || ranges_overlap(token_addr, token_len, req.requests as usize, request_len)
    {
        return INVALID;
    }

    let existing_bytes: &[u8] = if existing_len == 0 {
        &[]
    } else {
        // SAFETY: span_is_valid and non-overlap with `token` checked above.
        unsafe { std::slice::from_raw_parts(req.existing_layers, existing_len) }
    };
    let request_bytes: &[u8] = if request_len == 0 {
        &[]
    } else {
        // SAFETY: span_is_valid and non-overlap with `token` checked above.
        unsafe { std::slice::from_raw_parts(req.requests, request_len) }
    };

    match catch_unwind(AssertUnwindSafe(|| {
        prepare_inner(&req, existing_bytes, request_bytes)
    })) {
        Ok(Ok(value)) => {
            // SAFETY: `token` is non-null, aligned, writable, and non-overlapping.
            unsafe {
                std::ptr::write(token, value);
            }
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the serialized immutable layer plan for `token`. Returns required byte
/// length (`>= 0`) and copies into `output` ONLY when `required <= capacity`.
/// Insufficient capacity (including NULL/0 query) leaves `output` untouched.
/// Unknown, released, or closing token returns `-1` (`-ABSENT`); rejected
/// output descriptors (null with nonzero capacity, `capacity > isize::MAX`, or
/// address-space wrap) return `-3` (`-INVALID`).
///
/// # Safety
/// Null-with-0-capacity queries and descriptors rejected by the descriptor
/// checks above are safe to pass. For any nonzero `capacity` that passes
/// descriptor checks, `output` must address a caller-owned allocation of at
/// least `capacity` writable bytes (may be uninitialized) with exclusive access
/// during this call; the ABI cannot probe caller allocation bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_layer_plan_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if (capacity != 0 && output.is_null())
        || capacity > isize::MAX as usize
        || (capacity != 0 && (output as usize).checked_add(capacity).is_none())
    {
        return -(INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(
        || -> Result<(Arc<[u8]>, LeaseGuard), i32> {
            let store = plans()?;
            let plan = store.plans.get(&token).ok_or(ABSENT)?;
            if plan.closing {
                return Err(ABSENT);
            }
            plan.active_leases.fetch_add(1, Ordering::AcqRel);
            Ok((
                Arc::clone(&plan.bytes),
                LeaseGuard(Arc::clone(&plan.active_leases)),
            ))
        },
    ));
    match result {
        Ok(Ok((bytes, _lease))) => {
            if bytes.len() <= capacity && !bytes.is_empty() {
                // SAFETY: `output` validated for `capacity >= bytes.len()` writable bytes.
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

/// Initiate close-and-drain for `token`. Rejects new read acquisitions and frees
/// the plan and its byte charge when active read leases reach zero (`OK`).
/// Returns `BUSY` (15) if an active read lease is in flight (retaining the plan
/// and byte charge until drained); caller must retain `token` and retry
/// `release_v1`. Unknown or already-released token (including `0`) returns
/// `ABSENT` (1).
///
/// # Safety
/// Safe to call with any `u64` value; no pointers are accepted or dereferenced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_import_layer_plan_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = plans()?;
        let plan = store.plans.get_mut(&token).ok_or(ABSENT)?;
        plan.closing = true;
        if plan.active_leases.load(Ordering::Acquire) > 0 {
            return Err(BUSY);
        }
        if let Some(removed) = store.plans.remove(&token) {
            store.total_bytes = store.total_bytes.saturating_sub(removed.bytes.len() as u64);
        }
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn encode_existing(records: &[(u32, [u8; 16], bool, &str)]) -> Vec<u8> {
        let mut buf = Vec::new();
        for &(index, uuid, has_uuid, name) in records {
            let rec_size = (EXISTING_PREFIX_SIZE + name.len()) as u32;
            put_u32(&mut buf, ABI_VERSION);
            put_u32(&mut buf, rec_size);
            put_u32(&mut buf, index);
            put_u32(&mut buf, u32::from(has_uuid));
            buf.extend_from_slice(&uuid);
            put_u64(&mut buf, name.len() as u64);
            buf.extend_from_slice(name.as_bytes());
        }
        buf
    }

    fn encode_requests(records: &[([u8; 4], &str)]) -> Vec<u8> {
        let mut buf = Vec::new();
        for &(rgba, name) in records {
            let rec_size = (REQUEST_PREFIX_SIZE + name.len()) as u32;
            put_u32(&mut buf, ABI_VERSION);
            put_u32(&mut buf, rec_size);
            buf.extend_from_slice(&rgba);
            put_u32(&mut buf, 0);
            put_u64(&mut buf, name.len() as u64);
            buf.extend_from_slice(name.as_bytes());
        }
        buf
    }

    #[test]
    fn close_and_drain_rejects_new_reads_returns_busy_then_frees_after_drain() {
        let _serial = serial();
        let existing = encode_existing(&[(0, [0u8; 16], false, "A")]);
        let requests = encode_requests(&[([10, 20, 30, 255], "B")]);
        let req = ImportLayerPlanPrepareV1 {
            abi_version: ABI_VERSION,
            record_size: PREPARE_SIZE,
            next_index: 1,
            flags: 0,
            existing_layers: existing.as_ptr(),
            existing_count: 1,
            existing_byte_len: existing.len() as u64,
            requests: requests.as_ptr(),
            request_count: 1,
            request_byte_len: requests.len() as u64,
        };
        let mut token = 0u64;
        assert_eq!(
            unsafe { narwhal_import_layer_plan_prepare_v1(&req, &mut token) },
            OK
        );
        assert_ne!(token, 0);

        let (lease, plan_len) = {
            let store = plans().unwrap();
            let plan = store.plans.get(&token).unwrap();
            plan.active_leases.fetch_add(1, Ordering::AcqRel);
            (
                LeaseGuard(Arc::clone(&plan.active_leases)),
                plan.bytes.len() as u64,
            )
        };
        assert!(plans().unwrap().total_bytes >= plan_len);

        // Release while lease is active: must return BUSY and retain plan + charge.
        assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(token) }, BUSY);
        assert!(plans().unwrap().total_bytes >= plan_len);
        // Closing state must reject new read acquisitions.
        assert_eq!(
            unsafe { narwhal_import_layer_plan_read_v1(token, std::ptr::null_mut(), 0) },
            -(ABSENT as i64)
        );

        // Drain the lease; retry release succeeds and frees the token + charge.
        drop(lease);
        assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(token) }, OK);
        assert_eq!(
            unsafe { narwhal_import_layer_plan_release_v1(token) },
            ABSENT
        );
    }

    #[test]
    fn aggregate_byte_budget_rejects_overflow_and_recovers_on_release() {
        let _serial = serial();
        let requests = encode_requests(&[([1, 2, 3, 255], "B")]);
        let req = ImportLayerPlanPrepareV1 {
            abi_version: ABI_VERSION,
            record_size: PREPARE_SIZE,
            next_index: 0,
            flags: 0,
            existing_layers: std::ptr::null(),
            existing_count: 0,
            existing_byte_len: 0,
            requests: requests.as_ptr(),
            request_count: 1,
            request_byte_len: requests.len() as u64,
        };
        let saved_total = {
            let mut store = plans().unwrap();
            let prev = store.total_bytes;
            store.total_bytes = MAX_TOTAL_PLAN_BYTES - 10;
            prev
        };
        let mut sentinel = 777u64;
        assert_eq!(
            unsafe { narwhal_import_layer_plan_prepare_v1(&req, &mut sentinel) },
            LIMIT
        );
        assert_eq!(sentinel, 777);
        {
            let mut store = plans().unwrap();
            assert_eq!(store.active_reservations, 0);
            assert_eq!(store.total_bytes, MAX_TOTAL_PLAN_BYTES - 10);
            store.total_bytes = saved_total;
        }
        assert_eq!(
            unsafe { narwhal_import_layer_plan_prepare_v1(&req, &mut sentinel) },
            OK
        );
        assert_eq!(
            unsafe { narwhal_import_layer_plan_release_v1(sentinel) },
            OK
        );
    }

    #[test]
    fn maybe_uninit_outputs_succeed_without_preinitialization() {
        let _serial = serial();
        let existing = encode_existing(&[(0, [0u8; 16], false, "A")]);
        let requests = encode_requests(&[([1, 2, 3, 255], "B")]);
        let req = ImportLayerPlanPrepareV1 {
            abi_version: ABI_VERSION,
            record_size: PREPARE_SIZE,
            next_index: 1,
            flags: 0,
            existing_layers: existing.as_ptr(),
            existing_count: 1,
            existing_byte_len: existing.len() as u64,
            requests: requests.as_ptr(),
            request_count: 1,
            request_byte_len: requests.len() as u64,
        };
        let mut token = std::mem::MaybeUninit::<u64>::uninit();
        assert_eq!(
            unsafe { narwhal_import_layer_plan_prepare_v1(&req, token.as_mut_ptr()) },
            OK
        );
        let token = unsafe { token.assume_init() };
        let required = unsafe { narwhal_import_layer_plan_read_v1(token, std::ptr::null_mut(), 0) };
        assert!(required > 0);
        let mut out = vec![std::mem::MaybeUninit::<u8>::uninit(); required as usize];
        let got = unsafe {
            narwhal_import_layer_plan_read_v1(token, out.as_mut_ptr().cast::<u8>(), out.len())
        };
        assert_eq!(got, required);
        assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(token) }, OK);
    }
}
