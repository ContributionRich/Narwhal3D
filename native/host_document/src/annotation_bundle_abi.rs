// SPDX-License-Identifier: GPL-3.0-or-later
//! The C interface, version 1, of [`crate::annotation_bundle`]; the rules are written down in
//! `include/narwhal_annotation_bundle.h`.
//!
//! Results are bytes this side owns, named by a token of slot and generation. No lock is
//! held while openNURBS works, and nothing here calls back into the caller.
#![allow(unsafe_code)]

use crate::annotation_bundle::{
    extract, replace, validate, Bundle, Refusal, Status, Uuid, ABI_VERSION, MAX_ANNOTATIONS,
    MAX_BUNDLE_BYTES, MAX_MODEL_BYTES,
};
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub const OK: i32 = 0;
pub const MAX_TOKENS: usize = 1024;
/// All live results together.
pub const MAX_LIVE_BYTES: usize = 1 << 30;

/// One request for extract, validate or replace; the fields a call does not use are zero.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnnotationBundleRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub model: *const u8,
    pub model_len: u64,
    pub ids: *const u8,
    pub id_count: u64,
    pub id_byte_len: u64,
    pub bundle_token: u64,
    pub bundle: *const u8,
    pub bundle_len: u64,
    pub error_out: *mut u8,
    pub error_capacity: u64,
    pub error_len: *mut u64,
    pub offending_id: *mut u8,
}
const REQUEST_SIZE: u32 = std::mem::size_of::<AnnotationBundleRequestV1>() as u32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Life {
    Active,
    Cancelled,
    Closing,
}
struct Entry {
    generation: u32,
    life: Life,
    /// leases, and calls that are using the bytes right now
    users: usize,
    bytes: Arc<[u8]>,
}
struct Store {
    generation: u32,
    slots: Vec<Option<Entry>>,
    next_lease: u64,
    leases: HashMap<u64, u64>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

struct Held(MutexGuard<'static, Option<Store>>);
impl Held {
    fn store(&mut self) -> &mut Store {
        self.0.get_or_insert_with(|| Store {
            generation: 1,
            slots: Vec::new(),
            next_lease: 1,
            leases: HashMap::new(),
        })
    }
}
fn held() -> Result<Held, Status> {
    STORE
        .lock()
        .map(Held)
        .map_err(|_: PoisonError<_>| Status::Poisoned)
}

impl Store {
    fn slot_of(token: u64) -> Option<(u32, usize)> {
        let (generation, slot) = ((token >> 32) as u32, (token & 0xFFFF_FFFF) as usize);
        (generation != 0)
            .then(|| slot.checked_sub(1))
            .flatten()
            .map(|s| (generation, s))
    }
    fn entry(&mut self, token: u64) -> Result<&mut Entry, Status> {
        let (generation, slot) = Self::slot_of(token).ok_or(Status::Absent)?;
        let entry = (self.slots.get_mut(slot))
            .and_then(Option::as_mut)
            .ok_or(Status::Absent)?;
        if entry.generation != generation {
            return Err(Status::Stale);
        }
        Ok(entry)
    }
    /// The entry when it may be used by a new call.
    fn active(&mut self, token: u64) -> Result<&mut Entry, Status> {
        let entry = self.entry(token)?;
        match entry.life {
            Life::Active => Ok(entry),
            Life::Cancelled => Err(Status::Cancelled),
            Life::Closing => Err(Status::Closed),
        }
    }
    fn publish(&mut self, bytes: Vec<u8>) -> Result<u64, Status> {
        let live: usize = self.slots.iter().flatten().map(|e| e.bytes.len()).sum();
        if live.saturating_add(bytes.len()) > MAX_LIVE_BYTES {
            return Err(Status::Limit);
        }
        let slot = (self.slots.iter().position(Option::is_none)).unwrap_or(self.slots.len());
        let generation = self.generation;
        if slot >= MAX_TOKENS || generation == u32::MAX {
            return Err(Status::Limit);
        }
        if slot == self.slots.len() {
            self.slots.push(None);
        }
        let entry = self.slots.get_mut(slot).ok_or(Status::Limit)?;
        *entry = Some(Entry {
            generation,
            life: Life::Active,
            users: 0,
            bytes: bytes.into(),
        });
        self.generation = generation + 1;
        Ok(u64::from(generation) << 32 | (slot as u64 + 1))
    }
}

/// The bytes of a live token, kept from being freed until this is dropped.
struct Pinned {
    token: u64,
    bytes: Arc<[u8]>,
}
impl Pinned {
    fn new(token: u64) -> Result<Self, Status> {
        let mut held = held()?;
        let entry = held.store().active(token)?;
        entry.users += 1;
        Ok(Self {
            token,
            bytes: Arc::clone(&entry.bytes),
        })
    }
}
impl Drop for Pinned {
    fn drop(&mut self) {
        if let Ok(mut held) = held() {
            if let Ok(entry) = held.store().entry(self.token) {
                entry.users = entry.users.saturating_sub(1);
            }
        }
    }
}

/// A caller's memory, as addresses.
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    len: usize,
}
impl Span {
    /// `len` bytes at `p`, aligned to `align`; empty for a null pointer with no length.
    fn of<T>(p: *const T, len: u64, max: usize, align: usize) -> Result<Self, Status> {
        let start = p as usize;
        let len = usize::try_from(len).map_err(|_| Status::Limit)?;
        if len > max {
            return Err(Status::Limit);
        }
        if (start == 0) != (len == 0)
            || !start.is_multiple_of(align)
            || start.checked_add(len).is_none()
        {
            return Err(Status::Invalid);
        }
        Ok(Self { start, len })
    }
    fn overlaps(self, other: Self) -> bool {
        self.len != 0
            && other.len != 0
            && self.start < other.start + other.len
            && other.start < self.start + self.len
    }
    /// # Safety
    /// The caller of the C function vouches for the memory for the length of the call.
    unsafe fn bytes<'a>(self) -> &'a [u8] {
        if self.len == 0 {
            return &[];
        }
        std::slice::from_raw_parts(self.start as *const u8, self.len)
    }
}

/// Everything a request names, checked before a byte of it is read or written.
struct Admitted {
    model: Span,
    ids: Span,
    bundle: Span,
    bundle_token: u64,
    error_out: Span,
    error_len: Span,
    offending_id: Span,
}

/// # Safety
/// `request` is readable for the size it states when it is not null.
unsafe fn admit(
    request: *const AnnotationBundleRequestV1,
    token: Option<*mut u64>,
) -> Result<Admitted, Status> {
    if request.is_null() || !request.is_aligned() {
        return Err(Status::Invalid);
    }
    // the first two fields alone, in case the record is a shorter one of another version
    let head = request.cast::<u32>();
    if head.read() != ABI_VERSION || head.add(1).read() != REQUEST_SIZE {
        return Err(Status::Invalid);
    }
    let r = request.read();
    if r.flags != 0 || r.reserved != 0 {
        return Err(Status::Invalid);
    }
    if r.id_count.checked_mul(16) != Some(r.id_byte_len) {
        return Err(Status::Invalid);
    }
    let present = |p: bool, n: u64| if p { 0 } else { n };
    let out = Admitted {
        model: Span::of(r.model, r.model_len, MAX_MODEL_BYTES, 1)?,
        ids: Span::of(r.ids, r.id_byte_len, 16 * MAX_ANNOTATIONS, 1)?,
        bundle: Span::of(r.bundle, r.bundle_len, MAX_BUNDLE_BYTES, 1)?,
        bundle_token: r.bundle_token,
        error_out: Span::of(r.error_out, r.error_capacity, isize::MAX as usize, 1)?,
        error_len: Span::of(r.error_len, present(r.error_len.is_null(), 8), 8, 8)?,
        offending_id: Span::of(r.offending_id, present(r.offending_id.is_null(), 16), 16, 1)?,
    };
    let token = match token {
        Some(t) => Span::of(t, 8, 8, 8)?,
        None => Span { start: 0, len: 0 },
    };
    let record = Span {
        start: request as usize,
        len: REQUEST_SIZE as usize,
    };
    let outputs = [token, out.error_out, out.error_len, out.offending_id];
    for (i, a) in outputs.iter().enumerate() {
        let others = outputs.iter().skip(i + 1);
        if (others.chain([&record, &out.model, &out.ids, &out.bundle])).any(|b| a.overlaps(*b)) {
            return Err(Status::Invalid);
        }
    }
    Ok(out)
}

impl Admitted {
    /// The bundle of the request, from its bytes or its token; the pin lasts for the call.
    unsafe fn bundle(&self) -> Result<(Bundle, Option<Pinned>), Refusal> {
        let said = |s| Refusal::new(s, "the bundle token cannot be used");
        if (self.bundle.len != 0) == (self.bundle_token != 0) {
            return Err(Refusal::new(
                Status::Invalid,
                "give the bundle as bytes or as a token",
            ));
        }
        if self.bundle.len != 0 {
            return Ok((Bundle::decode(self.bundle.bytes())?, None));
        }
        let pin = Pinned::new(self.bundle_token).map_err(said)?;
        Ok((Bundle::decode(&pin.bytes)?, Some(pin)))
    }

    /// The words go out whole or not at all; their length always does.
    unsafe fn report(&self, refusal: &Refusal) {
        if let (Some(id), true) = (refusal.annotation, self.offending_id.len != 0) {
            std::ptr::copy_nonoverlapping(id.as_ptr(), self.offending_id.start as *mut u8, 16);
        }
        let words = refusal.message.as_bytes();
        if self.error_len.len != 0 {
            (self.error_len.start as *mut u64).write(words.len() as u64);
        }
        if self.error_out.len >= words.len() {
            let out = self.error_out.start as *mut u8;
            if !out.is_null() {
                std::ptr::copy_nonoverlapping(words.as_ptr(), out, words.len());
            }
        }
    }
}

fn status(f: impl FnOnce() -> Result<(), Status>) -> i32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => OK,
        Ok(Err(s)) => s as i32,
        Err(_) => Status::Panic as i32,
    }
}

/// Runs `work` and publishes its bytes; `*token` is written last, and only then.
///
/// # Safety
/// As [`admit`]; `token` is writable when it is not null.
unsafe fn produce(
    request: *const AnnotationBundleRequestV1,
    token: *mut u64,
    work: impl FnOnce(&Admitted) -> Result<(Vec<u8>, Option<Pinned>), Refusal>,
) -> i32 {
    status(|| {
        let admitted = admit(request, Some(token))?;
        let made = work(&admitted).and_then(|(bytes, pin)| {
            let refuse = |s| Refusal::new(s, "the result could not be kept");
            let mut held = held().map_err(refuse)?;
            if let Some(pin) = &pin {
                // cancelled or closed while the work was going on: no result
                let source = held.store().active(pin.token).map(|_| ());
                if let Err(s) = source {
                    drop(held);
                    return Err(Refusal::new(s, "the bundle was given up during the call"));
                }
            }
            let made = held.store().publish(bytes).map_err(refuse);
            drop(held); // before the pin, whose end takes the lock again
            made
        });
        match made {
            Ok(t) => {
                token.write(t);
                Ok(())
            }
            Err(refusal) => {
                admitted.report(&refusal);
                Err(refusal.status)
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn narwhal_annotation_bundle_abi() -> u32 {
    ABI_VERSION
}

/// Takes the annotations `ids` of `model` into a bundle and names it by `*token`.
///
/// # Safety
/// All memory the request names is valid for this call and not changed during it.
#[no_mangle]
pub unsafe extern "C" fn narwhal_annotation_bundle_extract_v1(
    request: *const AnnotationBundleRequestV1,
    token: *mut u64,
) -> i32 {
    produce(request, token, |r| {
        if r.bundle.len != 0 || r.bundle_token != 0 {
            return Err(Refusal::new(Status::Invalid, "extract takes no bundle"));
        }
        let ids: Vec<Uuid> = (r.ids.bytes().chunks_exact(16))
            .filter_map(|c| c.try_into().ok())
            .collect();
        Ok((extract(r.model.bytes(), &ids)?.encode()?, None))
    })
}

/// Checks the bundle of the request. Gives no token.
///
/// # Safety
/// As [`narwhal_annotation_bundle_extract_v1`].
#[no_mangle]
pub unsafe extern "C" fn narwhal_annotation_bundle_validate_v1(
    request: *const AnnotationBundleRequestV1,
) -> i32 {
    status(|| {
        let admitted = admit(request, None)?;
        let checked = if admitted.model.len != 0 || admitted.ids.len != 0 {
            Err(Refusal::new(
                Status::Invalid,
                "validate takes only a bundle",
            ))
        } else {
            (admitted.bundle()).and_then(|(bundle, _pin)| validate(&bundle))
        };
        checked.map_err(|refusal| {
            admitted.report(&refusal);
            refusal.status
        })
    })
}

/// Puts the bundle into a private copy of `model` and names the new archive by `*token`.
///
/// # Safety
/// As [`narwhal_annotation_bundle_extract_v1`].
#[no_mangle]
pub unsafe extern "C" fn narwhal_annotation_bundle_replace_v1(
    request: *const AnnotationBundleRequestV1,
    token: *mut u64,
) -> i32 {
    produce(request, token, |r| {
        if r.ids.len != 0 {
            return Err(Refusal::new(Status::Invalid, "replace takes no ids"));
        }
        let (bundle, pin) = r.bundle()?;
        Ok((replace(r.model.bytes(), &bundle)?, pin))
    })
}

/// The length of a token's bytes, copied to `output` when they fit; a negative status else.
///
/// # Safety
/// `output` is writable for `capacity` bytes, or null with no capacity.
#[no_mangle]
pub unsafe extern "C" fn narwhal_annotation_bundle_read_v1(
    token: u64,
    output: *mut u8,
    capacity: u64,
) -> i64 {
    let mut len = 0;
    let code = status(|| {
        let out = Span::of(output, capacity, isize::MAX as usize, 1)?;
        let pin = Pinned::new(token)?;
        len = pin.bytes.len() as i64;
        if out.len >= pin.bytes.len() {
            std::ptr::copy_nonoverlapping(pin.bytes.as_ptr(), output, pin.bytes.len());
        }
        Ok(())
    });
    if code == OK {
        len
    } else {
        -i64::from(code)
    }
}

/// Closes a token, and frees it when nothing uses it any more; `Busy` until then.
#[no_mangle]
pub extern "C" fn narwhal_annotation_bundle_release_v1(token: u64) -> i32 {
    status(|| {
        let mut held = held()?;
        let store = held.store();
        let entry = store.entry(token)?;
        entry.life = Life::Closing;
        if entry.users > 0 {
            return Err(Status::Busy);
        }
        if let Some(slot) = Store::slot_of(token).and_then(|(_, s)| store.slots.get_mut(s)) {
            *slot = None;
        }
        Ok(())
    })
}

/// No new call may use the token; it still has to be released.
#[no_mangle]
pub extern "C" fn narwhal_annotation_bundle_cancel_v1(token: u64) -> i32 {
    status(|| {
        let mut held = held()?;
        let entry = held.store().entry(token)?;
        if entry.life == Life::Closing {
            return Err(Status::Closed);
        }
        entry.life = Life::Cancelled;
        Ok(())
    })
}

/// Keeps a token from being freed until the lease is released.
///
/// # Safety
/// `lease` is writable when it is not null.
#[no_mangle]
pub unsafe extern "C" fn narwhal_annotation_bundle_lease_acquire_v1(
    token: u64,
    lease: *mut u64,
) -> i32 {
    status(|| {
        Span::of(lease, 8, 8, 8)?;
        let mut held = held()?;
        let store = held.store();
        store.active(token)?;
        let id = store.next_lease;
        store.next_lease = id.checked_add(1).ok_or(Status::Limit)?;
        store.entry(token)?.users += 1;
        store.leases.insert(id, token);
        lease.write(id);
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn narwhal_annotation_bundle_lease_release_v1(lease: u64) -> i32 {
    status(|| {
        let mut held = held()?;
        let store = held.store();
        let token = store.leases.remove(&lease).ok_or(Status::Absent)?;
        if let Ok(entry) = store.entry(token) {
            entry.users = entry.users.saturating_sub(1);
        }
        Ok(())
    })
}
