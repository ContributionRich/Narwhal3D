//! Capture-owned binding restore deltas (#631, OURS policy).
//!
//! `prepare` validates a history payload's owned master capture exactly as
//! `Registry::restore_masters` does, pins every captured binding's entry
//! (`Capture::binding_restore_delta_view`), and serializes one immutable
//! delta: removals are the caller-frozen active domain minus the captured
//! domain, binds are every captured binding. `read` returns those bytes under
//! caller-capacity semantics (insufficient capacity writes nothing); `release`
//! drains the pins exactly once. `prepare_v1` is the offline producer: its
//! `active_domain` is caller-supplied frozen input and it never mutates a live
//! binding. Slice 3b (A1) adds the LIVE route Undo/Redo uses: `prepare_live_v1`
//! freezes the active domain natively from the live bindings, and `apply_v1`
//! applies that delta to them -- refusing STALE if they changed in between --
//! so no host-side object list exists.

use crate::master_store::{self, PinnedBinding};
use crate::{HISTORY_REGISTRY, history};
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;
/// Serialized header record size (see the task-local header).
pub const HEADER_SIZE: usize = 48;
/// Serialized remove record size.
pub const REMOVE_SIZE: usize = 32;
/// Serialized bind record fixed prefix size; key/data/recipe/wrapper follow.
pub const BIND_PREFIX_SIZE: usize = 104;
pub const KIND_REMOVE: u32 = 1;
pub const KIND_BIND: u32 = 2;
pub const FLAG_HAS_RECIPE: u32 = 1;
/// `apply_v1`: the live bindings changed since `prepare_live_v1` froze them, or
/// the delta was prepared offline (no live basis), or it was already applied.
pub const STALE: i32 = 14;

// OURS: admission bounds for this delta API only.
const MAX_ACTIVE: u64 = 1_000_000;
const MAX_DELTAS: usize = 4096;
const MAX_DELTA_BYTES: u64 = 512 * 1024 * 1024;

/// v1 prepare request. Begins with `abi_version`/`record_size`; the frozen
/// active domain is `active_count` non-nil, duplicate-free 16-byte UUIDs at
/// `active_domain`, and `active_byte_len` must equal `active_count * 16`
/// (checked). Re-serialized layout is defined in the task-local C header.
#[repr(C)]
pub struct BindingRestoreDeltaPrepareV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub history: u64,
    pub payload: u64,
    pub active_domain: *const u8,
    pub active_count: u64,
    pub active_byte_len: u64,
}

// SAFETY: the struct is plain data; the raw pointer is only copied here and
// dereferenced under the caller's stated-length contract in `prepare`.
unsafe impl Send for BindingRestoreDeltaPrepareV1 {}
unsafe impl Sync for BindingRestoreDeltaPrepareV1 {}

const PREPARE_SIZE: u32 = std::mem::size_of::<BindingRestoreDeltaPrepareV1>() as u32;

/// One prepared delta: the entry pins plus their serialized records. Holds
/// both until `release`, so pinned data survives dropping the source keys
/// and the history ownership that produced it.
struct Delta {
    // Ownership pin only: reads serve `bytes`; dropping the Delta at release
    // drains these entry pins exactly once.
    pins: Vec<PinnedBinding>,
    removals: Vec<master_store::ObjectId>,
    /// The live bindings `prepare_live_v1` froze (None: offline, or already applied).
    basis: Option<master_store::BindingBasis>,
    bytes: Vec<u8>,
}

struct DeltaStore {
    next_token: u64,
    deltas: HashMap<u64, Delta>,
}

static DELTAS: OnceLock<Mutex<DeltaStore>> = OnceLock::new();

fn deltas() -> Result<std::sync::MutexGuard<'static, DeltaStore>, i32> {
    DELTAS
        .get_or_init(|| {
            Mutex::new(DeltaStore {
                next_token: 1,
                deltas: HashMap::new(),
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

/// Serialize `removals` (in active-domain order) then `pins` (already sorted
/// by UUID). All lengths are checked; a record overflows or exceeds
/// MAX_DELTA_BYTES -> LIMIT.
fn serialize(
    token: u64,
    history: u64,
    payload: u64,
    removals: &[master_store::ObjectId],
    pins: &[PinnedBinding],
) -> Result<Vec<u8>, i32> {
    let total = |extra: u64| -> Result<u64, i32> {
        (HEADER_SIZE as u64)
            .checked_add((removals.len() * REMOVE_SIZE) as u64)
            .and_then(|n| n.checked_add(extra))
            .filter(|n| *n <= MAX_DELTA_BYTES)
            .ok_or(master_store::LIMIT)
    };
    let mut bind_bytes: u64 = 0;
    for pin in pins {
        let payload_len = (pin.key.len() as u64)
            .checked_add(pin.data.len() as u64)
            .and_then(|n| n.checked_add(pin.recipe.as_ref().map_or(0, |r| r.len() as u64)))
            .and_then(|n| n.checked_add(pin.wrapper.len() as u64))
            .ok_or(master_store::LIMIT)?;
        let record = (BIND_PREFIX_SIZE as u64)
            .checked_add(payload_len)
            .ok_or(master_store::LIMIT)?;
        if record > u32::MAX as u64 {
            return Err(master_store::LIMIT);
        }
        bind_bytes = bind_bytes.checked_add(record).ok_or(master_store::LIMIT)?;
    }
    let _ = total(bind_bytes)?;
    let mut out: Vec<u8> = Vec::with_capacity(total(bind_bytes)? as usize);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, HEADER_SIZE as u32);
    put_u64(&mut out, token);
    put_u64(&mut out, history);
    put_u64(&mut out, payload);
    put_u64(&mut out, removals.len() as u64);
    put_u64(&mut out, pins.len() as u64);
    debug_assert_eq!(out.len(), HEADER_SIZE);
    for id in removals {
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, REMOVE_SIZE as u32);
        put_u32(&mut out, KIND_REMOVE);
        put_u32(&mut out, 0);
        out.extend_from_slice(id);
    }
    for pin in pins {
        let recipe_len = pin.recipe.as_ref().map_or(0, |r| r.len());
        let record_size =
            BIND_PREFIX_SIZE + pin.key.len() + pin.data.len() + recipe_len + pin.wrapper.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, KIND_BIND);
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
    Ok(out)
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

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

/// Validate the frozen active-domain count/length and its readable span before
/// any pointer arithmetic or state access.
fn active_domain_len(request: &BindingRestoreDeltaPrepareV1) -> Result<usize, i32> {
    let Some(byte_len) = request.active_count.checked_mul(16) else {
        return Err(master_store::LIMIT);
    };
    if byte_len != request.active_byte_len {
        return Err(master_store::INVALID);
    }
    if request.active_count > MAX_ACTIVE {
        return Err(master_store::LIMIT);
    }
    let Ok(len) = usize::try_from(byte_len) else {
        return Err(master_store::LIMIT);
    };
    if !span_is_valid(request.active_domain, len) {
        return Err(master_store::INVALID);
    }
    Ok(len)
}

fn prepare(request: &BindingRestoreDeltaPrepareV1) -> Result<u64, i32> {
    if request.abi_version != ABI_VERSION || request.record_size != PREPARE_SIZE {
        return Err(master_store::INVALID);
    }
    let _ = active_domain_len(request)?;
    let mut active: Vec<master_store::ObjectId> = Vec::new();
    let mut seen: HashSet<master_store::ObjectId> = HashSet::new();
    for i in 0..request.active_count as usize {
        // SAFETY: caller contract; the count*16 length was checked above.
        let raw = unsafe { std::slice::from_raw_parts(request.active_domain.add(i * 16), 16) };
        let id: master_store::ObjectId = raw.try_into().map_err(|_| master_store::INVALID)?;
        if id == [0; 16] || !seen.insert(id) {
            return Err(master_store::INVALID);
        }
        active.push(id);
    }
    store_delta(request.history, request.payload, Some(active))
}

/// Pin `payload`'s capture and store one delta. `active` None freezes the live
/// bound objects natively (the live route) and records them as the apply basis.
fn store_delta(
    history: u64,
    payload: u64,
    active: Option<Vec<master_store::ObjectId>>,
) -> Result<u64, i32> {
    // Hold the history lock across the store pin, exactly as
    // `narwhal_history_restore_masters_v1` does, so the owned capture cannot
    // retire between validation and pinning.
    let registry = HISTORY_REGISTRY.get_or_init(|| Mutex::new(history::Registry::default()));
    let guard = registry.lock().map_err(|_| master_store::POISONED)?;
    let capture = guard.prepare_binding_restore_delta(history, payload)?;
    let (pins, active, basis) = master_store::with_store(|s| {
        let pins = s.binding_restore_delta_view(capture)?;
        Ok(match active {
            Some(active) => (pins, active, None),
            None => {
                let (live, basis) = s.live_binding_domain();
                (pins, live, Some(basis))
            }
        })
    })?;
    drop(guard);
    let captured: HashSet<master_store::ObjectId> = pins.iter().map(|p| p.object).collect();
    let removals: Vec<master_store::ObjectId> = active
        .iter()
        .copied()
        .filter(|id| !captured.contains(id))
        .collect();
    let mut store = deltas()?;
    if store.deltas.len() >= MAX_DELTAS {
        return Err(master_store::LIMIT);
    }
    let mut token = store.next_token;
    while token == 0 || store.deltas.contains_key(&token) {
        token = token.checked_add(1).ok_or(master_store::LIMIT)?;
    }
    let bytes = serialize(token, history, payload, &removals, &pins)?;
    store.next_token = token.checked_add(1).ok_or(master_store::LIMIT)?;
    store.deltas.insert(
        token,
        Delta {
            pins,
            removals,
            basis,
            bytes,
        },
    );
    Ok(token)
}

/// Apply the live delta `token` (see `Store::apply_binding_delta`). An offline
/// delta (no live basis) or a second apply refuses STALE.
fn apply(token: u64) -> Result<u64, i32> {
    let mut store = deltas()?;
    let delta = store.deltas.get_mut(&token).ok_or(master_store::ABSENT)?;
    let basis = delta.basis.as_ref().ok_or(STALE)?;
    let changed =
        master_store::with_store(|s| s.apply_binding_delta(basis, &delta.removals, &delta.pins))?;
    // Exactly once: the basis has served its apply (and stops forcing live copies).
    delta.basis = None;
    Ok(changed)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_binding_restore_delta_abi() -> u32 {
    ABI_VERSION
}

/// Prepare an immutable restore delta from the capture payload `history` owns.
/// On success writes the token to `*token` (never 0); on any failure `*token`
/// is untouched and no delta exists. Mutates no live binding.
/// Statuses: 0 ok, 3 invalid (ABI/record size, length mismatch, nil or
/// duplicate UUID), 5 limit (count overflow, bounds), 6 corrupt,
/// 7 panic, 8 poisoned, 10 unknown history, 11 unknown payload,
/// 12 payload owns no masters.
///
/// # Safety
/// `request` addresses one aligned `BindingRestoreDeltaPrepareV1`; when
/// `active_count > 0`, `active_domain` addresses `active_count * 16` readable
/// bytes for this call. `token` addresses one aligned, writable u64 that does
/// not overlap `request` or the active domain. No pointer is retained; the
/// active domain is copied before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_restore_delta_prepare_v1(
    request: *const BindingRestoreDeltaPrepareV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return master_store::INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<BindingRestoreDeltaPrepareV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return master_store::INVALID;
    }
    let request_address = request as usize;
    // Read the ABI metadata before trusting the caller's declared layout. The
    // unaligned reads form no typed reference even when the pointer is later
    // rejected for another reason.
    // SAFETY: non-null, and `read_unaligned` accepts any alignment.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != PREPARE_SIZE {
        return master_store::INVALID;
    }
    // SAFETY: non-null, aligned, and the accepted record layout covers the
    // whole struct; copying avoids forming a typed reference to caller memory.
    let request = unsafe { std::ptr::read(request) };
    let active_len = match active_domain_len(&request) {
        Ok(len) => len,
        Err(status) => return status,
    };
    // Reject write/read aliasing before any state change or token publication.
    let token_address = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(
        token_address,
        token_len,
        request_address,
        PREPARE_SIZE as usize,
    ) || ranges_overlap(
        token_address,
        token_len,
        request.active_domain as usize,
        active_len,
    ) {
        return master_store::INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| prepare(&request))) {
        Ok(Ok(value)) => {
            // SAFETY: caller provided one aligned, exclusive u64 outside every
            // input span.
            unsafe { *token = value };
            master_store::OK
        }
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}

/// LIVE route (A1 slice 3b): prepare the delta for `history`'s `payload`
/// with the active domain frozen natively from the live bound objects (sorted),
/// never from a host list. Same statuses as `prepare_v1`.
///
/// # Safety
/// `token` addresses one aligned, writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_restore_delta_prepare_live_v1(
    history: u64,
    payload: u64,
    token: *mut u64,
) -> i32 {
    if token.is_null() || !(token as usize).is_multiple_of(std::mem::align_of::<u64>()) {
        return master_store::INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| store_delta(history, payload, None))) {
        Ok(Ok(value)) => {
            // SAFETY: caller provided one aligned, exclusive u64.
            unsafe { *token = value };
            master_store::OK
        }
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}

/// Apply live delta `token` to the live bindings exactly once: every removal is
/// unbound and every captured binding is bound to its pinned exact entry
/// (reinstated if collected since). Writes how many bindings changed.
/// Statuses: 0 ok, 1 absent (unknown/released token), 2 generation mismatch,
/// 3 invalid, 5 limit, 7 panic, 8 poisoned, 14 STALE (live bindings changed
/// since prepare, an offline delta, or a second apply). A refusal changes nothing.
///
/// # Safety
/// `changed` addresses one aligned, writable u64.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_restore_delta_apply_v1(
    token: u64,
    changed: *mut u64,
) -> i32 {
    if changed.is_null() || !(changed as usize).is_multiple_of(std::mem::align_of::<u64>()) {
        return master_store::INVALID;
    }
    match catch_unwind(AssertUnwindSafe(|| apply(token))) {
        Ok(Ok(value)) => {
            // SAFETY: caller provided one aligned, exclusive u64.
            unsafe { *changed = value };
            master_store::OK
        }
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}

/// Read the prepared delta's serialized records. Returns the required byte
/// length, copying only when it fits: insufficient capacity (including a
/// zero-capacity length query) leaves `output` byte-for-byte untouched.
/// Unknown or released token -> a negated status (-1 absent).
///
/// # Safety
/// `output` addresses `capacity` writable bytes (or is null with
/// `capacity == 0` for a length query). The token must come from `prepare`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_restore_delta_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(master_store::INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<u8>, i32> {
        let store = deltas()?;
        let delta = store.deltas.get(&token).ok_or(master_store::ABSENT)?;
        Ok(delta.bytes.clone())
    }));
    match result {
        Ok(Ok(bytes)) => {
            if bytes.len() <= capacity {
                // SAFETY: capacity checked; caller owns the output exclusively.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
                }
            }
            bytes.len() as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(master_store::PANIC as i64),
    }
}

/// Release `token` and drain its pinned entries exactly once; the token is
/// dead afterwards. Unknown or already-released token -> 1 (absent).
///
/// # Safety
/// `token` must come from `prepare` and be released at most once by the
/// caller (concurrent releases are the caller's responsibility).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_binding_restore_delta_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = deltas()?;
        store
            .deltas
            .remove(&token)
            .map(|_| ())
            .ok_or(master_store::ABSENT)
    })) {
        Ok(Ok(())) => master_store::OK,
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}
