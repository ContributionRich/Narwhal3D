// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 tables: exact group archive snapshot & replacement admission/remap (#667, OURS policy).
//!
//! Owns C ABI admission, bounded generation-tagged token lifetime with close-and-drain/BUSY
//! enforcement, canonical snapshot/replacement binary records, and C changed-object records.
//! Group table slot/hole/membership planning delegates to `narwhal_history_json`
//! (`op: "group_restore_plan"`), never duplicating `application_core::group_restore`.

use narwhal_application_core::{
    narwhal_history_json, MAX_HISTORY_REQUEST_BYTES, MAX_OUTPUT_CAPACITY, MIN_OUTPUT_CAPACITY,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
};

pub const ABI_VERSION: u32 = 1;

pub const MAX_SLOTS: u32 = 10_000;
pub const MAX_GROUPS: usize = 1024;
pub const MAX_OBJECTS: usize = 100_000;
pub const MAX_NAME_BYTES: usize = 65_536;
pub const MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PAYLOAD_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_TOKENS: usize = 4096;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const INVALID: i32 = 2;
pub const LIMIT: i32 = 3;
pub const DANGLING_GROUP: i32 = 4;
pub const BUSY: i32 = 5;
pub const CANCELLED: i32 = 6;
pub const CLOSED: i32 = 7;
pub const INTERNAL: i32 = 8;
pub const POISONED: i32 = 9;
pub const PANIC: i32 = 10;

pub const KIND_SNAPSHOT_HEADER: u32 = 1;
pub const KIND_GROUP_ENTRY: u32 = 2;
pub const KIND_REPLACE_HEADER: u32 = 3;
pub const KIND_REPLACE_SLOT: u32 = 4;
pub const KIND_CHANGED_OBJECT: u32 = 5;

pub const SLOT_FLAG_HOLE: u32 = 1;

const SNAPSHOT_HEADER_SIZE: usize = 64;
const GROUP_ENTRY_PREFIX_SIZE: usize = 48;
const REPLACE_HEADER_SIZE: usize = 48;
const REPLACE_SLOT_PREFIX_SIZE: usize = 56;
const CHANGED_OBJECT_PREFIX_SIZE: usize = 40;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GroupInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub uuid: [u8; 16],
    pub index: u32,
    pub flags: u32,
    pub name: *const u8,
    pub name_len: u64,
    pub archive: *const u8,
    pub archive_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObjectInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub object_uuid: [u8; 16],
    pub groups: *const i32,
    pub group_count: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SnapshotRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub groups: *const GroupInputV1,
    pub group_count: u64,
    pub error_buf: *mut u8,
    pub error_capacity: usize,
    pub error_len: *mut u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplaceRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub target_snapshot_token: u64,
    pub target_archive: *const u8,
    pub target_archive_len: u64,
    pub current_groups: *const GroupInputV1,
    pub current_group_count: u64,
    pub objects: *const ObjectInputV1,
    pub object_count: u64,
    pub refused_object_uuid: *mut u8,
    pub error_buf: *mut u8,
    pub error_capacity: usize,
    pub error_len: *mut u64,
}

const GROUP_INPUT_SIZE: u32 = std::mem::size_of::<GroupInputV1>() as u32;
const OBJECT_INPUT_SIZE: u32 = std::mem::size_of::<ObjectInputV1>() as u32;
const SNAPSHOT_REQUEST_SIZE: u32 = std::mem::size_of::<SnapshotRequestV1>() as u32;
const REPLACE_REQUEST_SIZE: u32 = std::mem::size_of::<ReplaceRequestV1>() as u32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupRecord {
    pub uuid: [u8; 16],
    pub index: u32,
    pub name: String,
    pub archive: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectRecord {
    pub uuid: [u8; 16],
    pub groups: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotData {
    pub groups: Vec<GroupRecord>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
enum TokenPayload {
    Snapshot(SnapshotData),
    Replacement(Vec<u8>),
}

struct TokenSlot {
    payload: TokenPayload,
    leases: AtomicUsize,
    closing: AtomicBool,
    cancelled: AtomicBool,
}

/// Active read/replace lease on a `TokenSlot`. Released automatically on drop.
pub struct LeaseGuard {
    slot: Arc<TokenSlot>,
}

impl LeaseGuard {
    pub fn is_cancelled(&self) -> bool {
        self.slot.cancelled.load(Ordering::Acquire)
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.slot.leases.fetch_sub(1, Ordering::Release);
    }
}

struct StoreInner {
    next_token: u64,
    closing: bool,
    tokens: HashMap<u64, Arc<TokenSlot>>,
}

/// Process-isolated or global generation-tagged group archive token store with
/// close-and-drain and BUSY semantics.
pub struct GroupArchiveStore {
    inner: Mutex<StoreInner>,
}

impl Default for GroupArchiveStore {
    fn default() -> Self {
        Self::new()
    }
}

impl GroupArchiveStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(StoreInner {
                next_token: 1,
                closing: false,
                tokens: HashMap::new(),
            }),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, StoreInner>, i32> {
        self.inner.lock().map_err(|_| POISONED)
    }

    fn insert_payload(
        &self,
        build: impl FnOnce(u64) -> Result<TokenPayload, i32>,
    ) -> Result<u64, i32> {
        let mut guard = self.lock()?;
        if guard.closing {
            return Err(CLOSED);
        }
        if guard.tokens.len() >= MAX_TOKENS {
            return Err(LIMIT);
        }
        let mut token = guard.next_token;
        while token == 0 || guard.tokens.contains_key(&token) {
            token = token.checked_add(1).ok_or(LIMIT)?;
        }
        let next = token.checked_add(1).ok_or(LIMIT)?;
        let payload = build(token)?;
        guard.next_token = next;
        guard.tokens.insert(
            token,
            Arc::new(TokenSlot {
                payload,
                leases: AtomicUsize::new(0),
                closing: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
            }),
        );
        Ok(token)
    }

    /// Acquire a lease on an existing token without holding the store mutex across work.
    pub fn acquire_lease(&self, token: u64) -> Result<LeaseGuard, i32> {
        if token == 0 {
            return Err(ABSENT);
        }
        let guard = self.lock()?;
        if guard.closing {
            return Err(CLOSED);
        }
        let slot = guard.tokens.get(&token).ok_or(ABSENT)?.clone();
        if slot.closing.load(Ordering::Acquire) {
            return Err(CLOSED);
        }
        slot.leases.fetch_add(1, Ordering::AcqRel);
        // Re-check closing after incrementing leases to close the race with release/close.
        if guard.closing || slot.closing.load(Ordering::Acquire) {
            slot.leases.fetch_sub(1, Ordering::Release);
            return Err(CLOSED);
        }
        Ok(LeaseGuard { slot })
    }

    pub fn snapshot(&self, groups: Vec<GroupRecord>) -> Result<u64, (i32, String)> {
        let validated = validate_groups(groups)?;
        self.insert_payload(|token| {
            let bytes = serialize_snapshot(token, &validated)?;
            Ok(TokenPayload::Snapshot(SnapshotData {
                groups: validated,
                bytes,
            }))
        })
        .map_err(|s| (s, status_message(s).to_string()))
    }

    pub fn replace(
        &self,
        target_token: Option<u64>,
        target_archive: Option<&[u8]>,
        current_groups: Vec<GroupRecord>,
        objects: Vec<ObjectRecord>,
    ) -> Result<u64, (i32, Option<[u8; 16]>, String)> {
        let current = validate_groups(current_groups).map_err(|(s, m)| (s, None, m))?;
        validate_objects(&objects).map_err(|(s, m)| (s, None, m))?;

        let lease = match target_token {
            Some(tok) => {
                let g = self
                    .acquire_lease(tok)
                    .map_err(|s| (s, None, status_message(s).to_string()))?;
                Some(g)
            }
            None => None,
        };

        let target_groups = match (&lease, target_archive) {
            (Some(guard), None) => match &guard.slot.payload {
                TokenPayload::Snapshot(snap) => snap.groups.clone(),
                TokenPayload::Replacement(_) => {
                    return Err((
                        INVALID,
                        None,
                        "target_snapshot_token refers to a replacement, not a snapshot".into(),
                    ));
                }
            },
            (None, Some(bytes)) => decode_snapshot_archive(bytes).map_err(|(s, m)| (s, None, m))?,
            _ => {
                return Err((
                    INVALID,
                    None,
                    "exactly one of target_snapshot_token or target_archive is required".into(),
                ));
            }
        };

        if let Some(guard) = &lease {
            if guard.is_cancelled() {
                return Err((
                    CANCELLED,
                    None,
                    "snapshot token cancelled while replacing".into(),
                ));
            }
        }

        let plan = plan_group_restore(&current, &target_groups, &objects)?;

        if let Some(guard) = &lease {
            if guard.is_cancelled() {
                return Err((
                    CANCELLED,
                    None,
                    "snapshot token cancelled before publish".into(),
                ));
            }
        }

        // Check store closing right before publication so a concurrent close cancels cleanly.
        {
            let guard = self
                .lock()
                .map_err(|s| (s, None, status_message(s).to_string()))?;
            if guard.closing {
                return Err((
                    CANCELLED,
                    None,
                    "store closed before replacement publish".into(),
                ));
            }
            if let Some(l) = &lease {
                if l.is_cancelled() || l.slot.closing.load(Ordering::Acquire) {
                    return Err((
                        CANCELLED,
                        None,
                        "snapshot token closed before publish".into(),
                    ));
                }
            }
        }

        let target_by_id: HashMap<[u8; 16], &GroupRecord> =
            target_groups.iter().map(|g| (g.uuid, g)).collect();

        let mut slots_out = Vec::with_capacity(plan.slots.len());
        for slot in &plan.slots {
            if slot.is_hole {
                slots_out.push(ReplacementSlot {
                    is_hole: true,
                    index: slot.index,
                    uuid: slot.uuid,
                    name: slot.name.clone(),
                    archive: Vec::new(),
                });
            } else {
                let target = target_by_id.get(&slot.uuid).ok_or_else(|| {
                    (
                        INTERNAL,
                        None,
                        "group restore plan referenced unknown target UUID".to_string(),
                    )
                })?;
                slots_out.push(ReplacementSlot {
                    is_hole: false,
                    index: slot.index,
                    uuid: slot.uuid,
                    name: target.name.clone(),
                    archive: target.archive.clone(),
                });
            }
        }

        let mut changed_objects = Vec::new();
        for (obj, mapped) in objects.iter().zip(plan.members.iter()) {
            if obj.groups != *mapped {
                changed_objects.push(ChangedObject {
                    uuid: obj.uuid,
                    new_groups: mapped.clone(),
                });
            }
        }

        let token = self
            .insert_payload(|token| {
                let bytes =
                    serialize_replacement(token, &slots_out, plan.hole_count, &changed_objects)?;
                Ok(TokenPayload::Replacement(bytes))
            })
            .map_err(|s| (s, None, status_message(s).to_string()))?;

        // Re-check cancellation after insert; if cancelled during close, remove it cleanly.
        if let Some(l) = &lease {
            if l.is_cancelled() {
                if let Ok(mut g) = self.lock() {
                    g.tokens.remove(&token);
                }
                return Err((
                    CANCELLED,
                    None,
                    "snapshot token cancelled during publish".into(),
                ));
            }
        }

        Ok(token)
    }

    /// # Safety
    /// `output` must address `capacity` writable bytes, or be null when `capacity == 0`.
    pub unsafe fn read_into(&self, token: u64, output: *mut u8, capacity: usize) -> i64 {
        if output.is_null() && capacity != 0 {
            return -(INVALID as i64);
        }
        let lease = match self.acquire_lease(token) {
            Ok(l) => l,
            Err(status) => return -(status as i64),
        };
        if lease.is_cancelled() {
            return -(CANCELLED as i64);
        }
        let bytes: &[u8] = match &lease.slot.payload {
            TokenPayload::Snapshot(s) => &s.bytes,
            TokenPayload::Replacement(r) => r,
        };
        let required = bytes.len();
        if required <= capacity && !output.is_null() {
            // SAFETY: caller verified `output` holds `capacity >= required` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, required);
            }
        }
        required as i64
    }

    /// Close-and-drain one token: marks closing + cancels in-flight work, returns BUSY
    /// if active leases remain (>0), and frees only once leases == 0.
    pub fn release(&self, token: u64) -> i32 {
        if token == 0 {
            return ABSENT;
        }
        let mut guard = match self.lock() {
            Ok(g) => g,
            Err(s) => return s,
        };
        let Some(slot) = guard.tokens.get(&token) else {
            return ABSENT;
        };
        slot.closing.store(true, Ordering::Release);
        slot.cancelled.store(true, Ordering::Release);
        if slot.leases.load(Ordering::Acquire) > 0 {
            return BUSY;
        }
        guard.tokens.remove(&token);
        OK
    }

    /// Store-wide close-and-drain: rejects new acquisitions, cancels all pending work,
    /// drains/frees idle tokens, and returns BUSY if any token still has active leases.
    pub fn close(&self) -> i32 {
        let mut guard = match self.lock() {
            Ok(g) => g,
            Err(s) => return s,
        };
        guard.closing = true;
        let mut busy = false;
        let mut to_remove = Vec::new();
        for (&tok, slot) in &guard.tokens {
            slot.closing.store(true, Ordering::Release);
            slot.cancelled.store(true, Ordering::Release);
            if slot.leases.load(Ordering::Acquire) > 0 {
                busy = true;
            } else {
                to_remove.push(tok);
            }
        }
        for tok in to_remove {
            guard.tokens.remove(&tok);
        }
        if busy {
            BUSY
        } else {
            OK
        }
    }
}

static GLOBAL_STORE: OnceLock<GroupArchiveStore> = OnceLock::new();

fn global_store() -> &'static GroupArchiveStore {
    GLOBAL_STORE.get_or_init(GroupArchiveStore::new)
}

fn status_message(status: i32) -> &'static str {
    match status {
        OK => "ok",
        ABSENT => "unknown or released group archive token",
        INVALID => "invalid group archive request or payload",
        LIMIT => "group archive limit exceeded",
        DANGLING_GROUP => "dangling group membership reference",
        BUSY => "group archive token busy with active lease",
        CANCELLED => "group archive operation cancelled",
        CLOSED => "group archive token or store closed",
        INTERNAL => "internal group archive error",
        POISONED => "group archive store poisoned",
        PANIC => "group archive panic caught at ABI",
        _ => "unknown status",
    }
}

// ---------------------------------------------------------------- validation & spans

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

fn check_no_output_overlap(
    outputs: &[(usize, usize)],
    input_addr: usize,
    input_len: usize,
) -> bool {
    !outputs
        .iter()
        .any(|&(out_addr, out_len)| ranges_overlap(out_addr, out_len, input_addr, input_len))
}

fn format_uuid(u: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7], u[8], u[9], u[10], u[11], u[12], u[13],
        u[14], u[15]
    )
}

fn parse_uuid_str(text: &str) -> Result<[u8; 16], i32> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return Err(INTERNAL);
    }
    let mut out = [0u8; 16];
    let mut out_idx = 0usize;
    let mut i = 0usize;
    while i < 36 {
        if matches!(i, 8 | 13 | 18 | 23) {
            if bytes.get(i).copied() != Some(b'-') {
                return Err(INTERNAL);
            }
            i += 1;
            continue;
        }
        let pair = text.get(i..i + 2).ok_or(INTERNAL)?;
        let val = u8::from_str_radix(pair, 16).map_err(|_| INTERNAL)?;
        let slot = out.get_mut(out_idx).ok_or(INTERNAL)?;
        *slot = val;
        out_idx += 1;
        i += 2;
    }
    if out_idx != 16 {
        return Err(INTERNAL);
    }
    Ok(out)
}

fn validate_groups(mut groups: Vec<GroupRecord>) -> Result<Vec<GroupRecord>, (i32, String)> {
    if groups.len() > MAX_GROUPS {
        return Err((LIMIT, "group count exceeds 1024".into()));
    }
    let mut seen_uuids = HashSet::with_capacity(groups.len());
    let mut seen_indices = HashSet::with_capacity(groups.len());
    for g in &groups {
        if g.uuid == [0u8; 16] {
            return Err((INVALID, "group UUID must not be nil".into()));
        }
        if g.index >= MAX_SLOTS {
            return Err((LIMIT, format!("group index {} exceeds slot limit", g.index)));
        }
        if g.name.len() > MAX_NAME_BYTES {
            return Err((LIMIT, "group name exceeds 64 KiB".into()));
        }
        if g.archive.is_empty() {
            return Err((INVALID, "group archive bytes must not be empty".into()));
        }
        if g.archive.len() > MAX_ARCHIVE_BYTES {
            return Err((LIMIT, "group archive exceeds 16 MiB".into()));
        }
        if !seen_uuids.insert(g.uuid) {
            return Err((
                INVALID,
                format!("duplicate group UUID {}", format_uuid(&g.uuid)),
            ));
        }
        if !seen_indices.insert(g.index) {
            return Err((INVALID, format!("duplicate group index {}", g.index)));
        }
    }
    groups.sort_by_key(|g| g.index);
    Ok(groups)
}

fn validate_objects(objects: &[ObjectRecord]) -> Result<(), (i32, String)> {
    if objects.len() > MAX_OBJECTS {
        return Err((LIMIT, "object count exceeds 100000".into()));
    }
    let mut seen_uuids = HashSet::with_capacity(objects.len());
    for obj in objects {
        if obj.uuid == [0u8; 16] {
            return Err((INVALID, "object UUID must not be nil".into()));
        }
        if !seen_uuids.insert(obj.uuid) {
            return Err((
                INVALID,
                format!("duplicate object UUID {}", format_uuid(&obj.uuid)),
            ));
        }
        if obj.groups.len() > MAX_SLOTS as usize {
            return Err((LIMIT, "object group list exceeds slot limit".into()));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- history JSON delegation

struct PlannedSlot {
    is_hole: bool,
    index: u32,
    uuid: [u8; 16],
    name: String,
}

struct RestoredPlan {
    slots: Vec<PlannedSlot>,
    hole_count: u64,
    members: Vec<Vec<i32>>,
}

fn rows_to_json(groups: &[GroupRecord]) -> Value {
    Value::Array(
        groups
            .iter()
            .map(|g| {
                json!({
                    "Id": format_uuid(&g.uuid),
                    "Name": g.name,
                    "Index": g.index,
                })
            })
            .collect(),
    )
}

fn call_narwhal_history_json(request_bytes: &[u8]) -> Result<Value, (i32, String)> {
    if request_bytes.len() > MAX_HISTORY_REQUEST_BYTES {
        return Err((LIMIT, "group restore plan JSON exceeds 1 MiB limit".into()));
    }
    let mut output = vec![0u8; MIN_OUTPUT_CAPACITY];
    // SAFETY: `request_bytes` and `output` are valid, disjoint owned slices.
    let needed = unsafe {
        narwhal_history_json(
            request_bytes.as_ptr(),
            request_bytes.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    if needed < 0 {
        return Err((
            INTERNAL,
            "narwhal_history_json rejected output buffer".into(),
        ));
    }
    let needed_usize = usize::try_from(needed).map_err(|_| {
        (
            INTERNAL,
            "narwhal_history_json returned invalid byte count".to_string(),
        )
    })?;
    if needed_usize > output.len() {
        if needed_usize > MAX_OUTPUT_CAPACITY {
            return Err((
                LIMIT,
                "group restore plan reply exceeds output capacity".into(),
            ));
        }
        output.resize(needed_usize, 0);
        // SAFETY: `request_bytes` and resized `output` are valid, disjoint owned slices.
        let second = unsafe {
            narwhal_history_json(
                request_bytes.as_ptr(),
                request_bytes.len(),
                output.as_mut_ptr(),
                output.len(),
            )
        };
        if second != needed {
            return Err((
                INTERNAL,
                "narwhal_history_json returned inconsistent reply size".into(),
            ));
        }
    }
    let slice = output.get(..needed_usize).ok_or_else(|| {
        (
            INTERNAL,
            "narwhal_history_json reply out of bounds".to_string(),
        )
    })?;
    serde_json::from_slice::<Value>(slice).map_err(|e| {
        (
            INTERNAL,
            format!("invalid JSON from narwhal_history_json: {e}"),
        )
    })
}

fn find_dangling_object(
    current: &[GroupRecord],
    objects: &[ObjectRecord],
) -> Option<([u8; 16], i32)> {
    let valid: HashSet<i32> = current.iter().map(|g| g.index as i32).collect();
    for obj in objects {
        for &idx in &obj.groups {
            if idx < 0 || !valid.contains(&idx) {
                return Some((obj.uuid, idx));
            }
        }
    }
    None
}

fn plan_group_restore(
    current: &[GroupRecord],
    target: &[GroupRecord],
    objects: &[ObjectRecord],
) -> Result<RestoredPlan, (i32, Option<[u8; 16]>, String)> {
    if let Some((obj_uuid, bad_idx)) = find_dangling_object(current, objects) {
        return Err((
            DANGLING_GROUP,
            Some(obj_uuid),
            format!(
                "missing referenced group index {bad_idx} for object {}",
                format_uuid(&obj_uuid)
            ),
        ));
    }

    let members_json: Vec<Vec<i64>> = objects
        .iter()
        .map(|o| o.groups.iter().map(|&idx| i64::from(idx)).collect())
        .collect();
    let payload = json!({
        "op": "group_restore_plan",
        "current": rows_to_json(current),
        "target": rows_to_json(target),
        "members": members_json,
    });
    let request_bytes = serde_json::to_vec(&payload)
        .map_err(|e| (INTERNAL, None, format!("JSON serialization failed: {e}")))?;

    let reply = call_narwhal_history_json(&request_bytes).map_err(|(s, m)| (s, None, m))?;
    let status = reply.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "ok" {
        let code = reply
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let mapped = match code {
            "dangling_group_membership" => DANGLING_GROUP,
            "group_table_limit" | "scan_limit" => LIMIT,
            "invalid_group_id" | "duplicate_group_id" | "invalid_group_index" => INVALID,
            _ => INTERNAL,
        };
        return Err((mapped, None, format!("group_restore_plan refused: {code}")));
    }

    let result = reply.get("result").ok_or_else(|| {
        (
            INTERNAL,
            None,
            "missing result in history reply".to_string(),
        )
    })?;
    let holes_arr = result
        .get("holes")
        .and_then(Value::as_array)
        .ok_or_else(|| (INTERNAL, None, "missing holes array in plan".to_string()))?;
    let mut hole_ids = HashSet::with_capacity(holes_arr.len());
    for h in holes_arr {
        let id_str = h
            .as_str()
            .ok_or_else(|| (INTERNAL, None, "non-string hole id in plan".to_string()))?;
        let parsed = parse_uuid_str(id_str).map_err(|s| (s, None, "invalid hole UUID".into()))?;
        hole_ids.insert(parsed);
    }

    let slots_arr = result
        .get("slots")
        .and_then(Value::as_array)
        .ok_or_else(|| (INTERNAL, None, "missing slots array in plan".to_string()))?;
    let mut slots = Vec::with_capacity(slots_arr.len());
    for (expected_idx, item) in slots_arr.iter().enumerate() {
        let id_str = item
            .get("Id")
            .and_then(Value::as_str)
            .ok_or_else(|| (INTERNAL, None, "slot missing Id".to_string()))?;
        let name_str = item
            .get("Name")
            .and_then(Value::as_str)
            .ok_or_else(|| (INTERNAL, None, "slot missing Name".to_string()))?;
        let index_u64 = item
            .get("Index")
            .and_then(Value::as_u64)
            .ok_or_else(|| (INTERNAL, None, "slot missing Index".to_string()))?;
        if index_u64 != expected_idx as u64 {
            return Err((INTERNAL, None, "non-contiguous slot index in plan".into()));
        }
        let index = u32::try_from(index_u64)
            .map_err(|_| (LIMIT, None, "slot index overflow".to_string()))?;
        let uuid = parse_uuid_str(id_str).map_err(|s| (s, None, "invalid slot UUID".into()))?;
        let is_hole = hole_ids.contains(&uuid);
        slots.push(PlannedSlot {
            is_hole,
            index,
            uuid,
            name: name_str.to_string(),
        });
    }

    let members_arr = result
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| (INTERNAL, None, "missing members array in plan".to_string()))?;
    if members_arr.len() != objects.len() {
        return Err((
            INTERNAL,
            None,
            "plan members count does not match object count".into(),
        ));
    }
    let mut members = Vec::with_capacity(members_arr.len());
    for obj_members in members_arr {
        let arr = obj_members.as_array().ok_or_else(|| {
            (
                INTERNAL,
                None,
                "invalid object member list in plan".to_string(),
            )
        })?;
        let mut out = Vec::with_capacity(arr.len());
        for m in arr {
            let idx = m
                .as_u64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(|| (INTERNAL, None, "invalid remapped group index".to_string()))?;
            out.push(idx);
        }
        members.push(out);
    }

    Ok(RestoredPlan {
        slots,
        hole_count: holes_arr.len() as u64,
        members,
    })
}

// ---------------------------------------------------------------- serialization & decoding

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn read_u32(bytes: &[u8], at: usize) -> Result<u32, i32> {
    let slice = bytes.get(at..at + 4).ok_or(INVALID)?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| INVALID)?;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64(bytes: &[u8], at: usize) -> Result<u64, i32> {
    let slice = bytes.get(at..at + 8).ok_or(INVALID)?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| INVALID)?;
    Ok(u64::from_le_bytes(arr))
}

fn serialize_snapshot(token: u64, groups: &[GroupRecord]) -> Result<Vec<u8>, i32> {
    let mut records_len = 0usize;
    for g in groups {
        let rec_len = GROUP_ENTRY_PREFIX_SIZE
            .checked_add(g.name.len())
            .and_then(|n| n.checked_add(g.archive.len()))
            .ok_or(LIMIT)?;
        if u32::try_from(rec_len).is_err() {
            return Err(LIMIT);
        }
        records_len = records_len.checked_add(rec_len).ok_or(LIMIT)?;
    }
    let total_len = SNAPSHOT_HEADER_SIZE
        .checked_add(records_len)
        .filter(|&n| n <= MAX_PAYLOAD_BYTES)
        .ok_or(LIMIT)?;

    let mut body = Vec::with_capacity(records_len);
    for g in groups {
        let rec_size = (GROUP_ENTRY_PREFIX_SIZE + g.name.len() + g.archive.len()) as u32;
        push_u32(&mut body, ABI_VERSION);
        push_u32(&mut body, rec_size);
        push_u32(&mut body, KIND_GROUP_ENTRY);
        push_u32(&mut body, g.index);
        body.extend_from_slice(&g.uuid);
        push_u64(&mut body, g.name.len() as u64);
        push_u64(&mut body, g.archive.len() as u64);
        body.extend_from_slice(g.name.as_bytes());
        body.extend_from_slice(&g.archive);
    }

    let digest: [u8; 32] = Sha256::digest(&body).into();
    let mut out = Vec::with_capacity(total_len);
    push_u32(&mut out, ABI_VERSION);
    push_u32(&mut out, SNAPSHOT_HEADER_SIZE as u32);
    push_u32(&mut out, KIND_SNAPSHOT_HEADER);
    push_u32(&mut out, 0);
    push_u64(&mut out, token);
    push_u64(&mut out, groups.len() as u64);
    out.extend_from_slice(&digest);
    out.extend_from_slice(&body);
    Ok(out)
}

pub fn decode_snapshot_archive(bytes: &[u8]) -> Result<Vec<GroupRecord>, (i32, String)> {
    if bytes.len() < SNAPSHOT_HEADER_SIZE {
        return Err((
            INVALID,
            "snapshot archive shorter than 64-byte header".into(),
        ));
    }
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err((LIMIT, "snapshot archive exceeds payload limit".into()));
    }
    let abi = read_u32(bytes, 0).map_err(|s| (s, "truncated header".into()))?;
    let size = read_u32(bytes, 4).map_err(|s| (s, "truncated header".into()))?;
    let kind = read_u32(bytes, 8).map_err(|s| (s, "truncated header".into()))?;
    let flags = read_u32(bytes, 12).map_err(|s| (s, "truncated header".into()))?;
    let token = read_u64(bytes, 16).map_err(|s| (s, "truncated header".into()))?;
    let count = read_u64(bytes, 24).map_err(|s| (s, "truncated header".into()))?;
    let expected_sha = bytes
        .get(32..64)
        .ok_or_else(|| (INVALID, "truncated header digest".to_string()))?;

    if abi != ABI_VERSION || size != SNAPSHOT_HEADER_SIZE as u32 || kind != KIND_SNAPSHOT_HEADER {
        return Err((INVALID, "invalid snapshot header version/size/kind".into()));
    }
    if flags != 0 || token == 0 {
        return Err((INVALID, "invalid snapshot header flags or token".into()));
    }
    if count > MAX_GROUPS as u64 {
        return Err((LIMIT, "snapshot archive group count exceeds limit".into()));
    }

    let body = bytes
        .get(SNAPSHOT_HEADER_SIZE..)
        .ok_or_else(|| (INVALID, "missing snapshot body".to_string()))?;
    let actual_sha: [u8; 32] = Sha256::digest(body).into();
    if actual_sha.as_slice() != expected_sha {
        return Err((INVALID, "snapshot archive SHA-256 digest mismatch".into()));
    }

    let mut groups = Vec::with_capacity(count as usize);
    let mut at = SNAPSHOT_HEADER_SIZE;
    let mut prev_index: Option<u32> = None;
    for _ in 0..count {
        if bytes.len().saturating_sub(at) < GROUP_ENTRY_PREFIX_SIZE {
            return Err((INVALID, "truncated group entry record".into()));
        }
        let rec_abi = read_u32(bytes, at).map_err(|s| (s, "truncated group record".into()))?;
        let rec_size = read_u32(bytes, at + 4).map_err(|s| (s, "truncated group record".into()))?;
        let rec_kind = read_u32(bytes, at + 8).map_err(|s| (s, "truncated group record".into()))?;
        let index = read_u32(bytes, at + 12).map_err(|s| (s, "truncated group record".into()))?;
        let uuid_slice = bytes
            .get(at + 16..at + 32)
            .ok_or_else(|| (INVALID, "truncated group UUID".to_string()))?;
        let uuid: [u8; 16] = uuid_slice
            .try_into()
            .map_err(|_| (INVALID, "invalid group UUID slice".to_string()))?;
        let name_len =
            read_u64(bytes, at + 32).map_err(|s| (s, "truncated group name len".into()))?;
        let archive_len =
            read_u64(bytes, at + 40).map_err(|s| (s, "truncated group archive len".into()))?;

        if rec_abi != ABI_VERSION || rec_kind != KIND_GROUP_ENTRY {
            return Err((INVALID, "invalid group entry version or kind".into()));
        }
        if name_len > MAX_NAME_BYTES as u64
            || archive_len == 0
            || archive_len > MAX_ARCHIVE_BYTES as u64
        {
            return Err((INVALID, "invalid group entry name/archive length".into()));
        }
        let expected_rec_size = GROUP_ENTRY_PREFIX_SIZE
            .checked_add(name_len as usize)
            .and_then(|n| n.checked_add(archive_len as usize))
            .ok_or_else(|| (LIMIT, "group entry size overflow".to_string()))?;
        if rec_size as usize != expected_rec_size {
            return Err((INVALID, "group entry record_size mismatch".into()));
        }
        let end = at
            .checked_add(expected_rec_size)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| (INVALID, "truncated group entry payload".to_string()))?;
        if let Some(prev) = prev_index {
            if index <= prev {
                return Err((
                    INVALID,
                    "snapshot group entries must be strictly ordered by index".into(),
                ));
            }
        }
        prev_index = Some(index);

        let name_start = at + GROUP_ENTRY_PREFIX_SIZE;
        let name_end = name_start + name_len as usize;
        let name_bytes = bytes
            .get(name_start..name_end)
            .ok_or_else(|| (INVALID, "truncated group name".to_string()))?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|_| (INVALID, "group name is not valid UTF-8".to_string()))?
            .to_string();
        let archive = bytes
            .get(name_end..end)
            .ok_or_else(|| (INVALID, "truncated group archive".to_string()))?
            .to_vec();

        groups.push(GroupRecord {
            uuid,
            index,
            name,
            archive,
        });
        at = end;
    }

    if at != bytes.len() {
        return Err((INVALID, "trailing bytes in snapshot archive".into()));
    }
    validate_groups(groups)
}

struct ReplacementSlot {
    is_hole: bool,
    index: u32,
    uuid: [u8; 16],
    name: String,
    archive: Vec<u8>,
}

struct ChangedObject {
    uuid: [u8; 16],
    new_groups: Vec<i32>,
}

fn serialize_replacement(
    token: u64,
    slots: &[ReplacementSlot],
    hole_count: u64,
    changed_objects: &[ChangedObject],
) -> Result<Vec<u8>, i32> {
    let mut total_len = REPLACE_HEADER_SIZE;
    for s in slots {
        let rec_len = REPLACE_SLOT_PREFIX_SIZE
            .checked_add(s.name.len())
            .and_then(|n| n.checked_add(s.archive.len()))
            .ok_or(LIMIT)?;
        if u32::try_from(rec_len).is_err() {
            return Err(LIMIT);
        }
        total_len = total_len.checked_add(rec_len).ok_or(LIMIT)?;
    }
    for obj in changed_objects {
        let groups_bytes = obj.new_groups.len().checked_mul(4).ok_or(LIMIT)?;
        let rec_len = CHANGED_OBJECT_PREFIX_SIZE
            .checked_add(groups_bytes)
            .ok_or(LIMIT)?;
        if u32::try_from(rec_len).is_err() {
            return Err(LIMIT);
        }
        total_len = total_len.checked_add(rec_len).ok_or(LIMIT)?;
    }
    if total_len > MAX_PAYLOAD_BYTES {
        return Err(LIMIT);
    }

    let mut out = Vec::with_capacity(total_len);
    push_u32(&mut out, ABI_VERSION);
    push_u32(&mut out, REPLACE_HEADER_SIZE as u32);
    push_u32(&mut out, KIND_REPLACE_HEADER);
    push_u32(&mut out, 0);
    push_u64(&mut out, token);
    push_u64(&mut out, slots.len() as u64);
    push_u64(&mut out, hole_count);
    push_u64(&mut out, changed_objects.len() as u64);

    for s in slots {
        let rec_size = (REPLACE_SLOT_PREFIX_SIZE + s.name.len() + s.archive.len()) as u32;
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_size);
        push_u32(&mut out, KIND_REPLACE_SLOT);
        push_u32(&mut out, if s.is_hole { SLOT_FLAG_HOLE } else { 0 });
        push_u32(&mut out, s.index);
        push_u32(&mut out, 0);
        out.extend_from_slice(&s.uuid);
        push_u64(&mut out, s.name.len() as u64);
        push_u64(&mut out, s.archive.len() as u64);
        out.extend_from_slice(s.name.as_bytes());
        out.extend_from_slice(&s.archive);
    }

    for obj in changed_objects {
        let rec_size = (CHANGED_OBJECT_PREFIX_SIZE + obj.new_groups.len() * 4) as u32;
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_size);
        push_u32(&mut out, KIND_CHANGED_OBJECT);
        push_u32(&mut out, 0);
        out.extend_from_slice(&obj.uuid);
        push_u64(&mut out, obj.new_groups.len() as u64);
        for &g in &obj.new_groups {
            push_i32(&mut out, g);
        }
    }

    Ok(out)
}

// ---------------------------------------------------------------- C ABI marshalling

unsafe fn write_diag(
    error_buf: *mut u8,
    error_capacity: usize,
    error_len: *mut u64,
    message: &str,
) {
    let bytes = message.as_bytes();
    if !error_len.is_null() {
        // SAFETY: caller-provided aligned writable u64 verified non-overlapping.
        unsafe { *error_len = bytes.len() as u64 };
    }
    if !error_buf.is_null() && bytes.len() <= error_capacity {
        // SAFETY: caller-provided writable buffer verified non-overlapping.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_buf, bytes.len());
        }
    }
}

fn validate_diag_outputs(
    token: *mut u64,
    refused_object_uuid: Option<*mut u8>,
    error_buf: *mut u8,
    error_capacity: usize,
    error_len: *mut u64,
) -> Result<Vec<(usize, usize)>, i32> {
    if token.is_null() || !(token as usize).is_multiple_of(std::mem::align_of::<u64>()) {
        return Err(INVALID);
    }
    if error_buf.is_null() && error_capacity != 0 {
        return Err(INVALID);
    }
    if !mut_span_is_valid(error_buf, error_capacity) {
        return Err(INVALID);
    }
    if !error_len.is_null() && !(error_len as usize).is_multiple_of(std::mem::align_of::<u64>()) {
        return Err(INVALID);
    }
    let mut outputs = vec![(token as usize, std::mem::size_of::<u64>())];
    if let Some(uuid_ptr) = refused_object_uuid {
        if !uuid_ptr.is_null() {
            if !mut_span_is_valid(uuid_ptr, 16) {
                return Err(INVALID);
            }
            outputs.push((uuid_ptr as usize, 16));
        }
    }
    if error_capacity > 0 {
        outputs.push((error_buf as usize, error_capacity));
    }
    if !error_len.is_null() {
        outputs.push((error_len as usize, std::mem::size_of::<u64>()));
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            let Some(&(a_addr, a_len)) = outputs.get(i) else {
                return Err(INVALID);
            };
            let Some(&(b_addr, b_len)) = outputs.get(j) else {
                return Err(INVALID);
            };
            if ranges_overlap(a_addr, a_len, b_addr, b_len) {
                return Err(INVALID);
            }
        }
    }
    Ok(outputs)
}

const MAX_TOTAL_MEMBERSHIPS: usize = 4_000_000;

unsafe fn read_group_inputs(
    ptr: *const GroupInputV1,
    count: u64,
    outputs: &[(usize, usize)],
    copy_archives: bool,
) -> Result<(Vec<GroupRecord>, bool), (i32, String)> {
    if count > MAX_GROUPS as u64 {
        return Err((LIMIT, "group_count exceeds 1024".into()));
    }
    let count_usize = count as usize;
    if !span_is_valid(ptr, count_usize) {
        return Err((INVALID, "invalid groups pointer or alignment".into()));
    }
    let total_array_bytes = count_usize
        .checked_mul(std::mem::size_of::<GroupInputV1>())
        .ok_or_else(|| (LIMIT, "group array size overflow".to_string()))?;
    if !check_no_output_overlap(outputs, ptr as usize, total_array_bytes) {
        return Err((INVALID, "groups array overlaps output buffer".into()));
    }

    // Preflight all element spans and aggregate payload budget before any heap copy or diag write.
    let mut items = Vec::with_capacity(count_usize);
    let mut aggregate_bytes = SNAPSHOT_HEADER_SIZE;
    for i in 0..count_usize {
        // SAFETY: `ptr` is valid, aligned, and non-overlapping for `count_usize` entries.
        let elem_ptr = unsafe { ptr.add(i) };
        let (abi, size) = unsafe {
            (
                std::ptr::read_unaligned(elem_ptr.cast::<u32>()),
                std::ptr::read_unaligned(elem_ptr.cast::<u32>().add(1)),
            )
        };
        if abi != ABI_VERSION || size != GROUP_INPUT_SIZE {
            return Err((
                INVALID,
                "group input ABI version or record_size mismatch".into(),
            ));
        }
        let item = unsafe { std::ptr::read(elem_ptr) };
        if item.name_len > MAX_NAME_BYTES as u64 {
            return Err((LIMIT, "group name exceeds 64 KiB".into()));
        }
        if item.archive_len == 0 {
            return Err((INVALID, "group archive must not be empty".into()));
        }
        if item.archive_len > MAX_ARCHIVE_BYTES as u64 {
            return Err((LIMIT, "group archive exceeds 16 MiB".into()));
        }
        let name_len = item.name_len as usize;
        let archive_len = item.archive_len as usize;
        if !span_is_valid(item.name, name_len) || !span_is_valid(item.archive, archive_len) {
            return Err((INVALID, "invalid group name or archive span".into()));
        }
        if !check_no_output_overlap(outputs, item.name as usize, name_len)
            || !check_no_output_overlap(outputs, item.archive as usize, archive_len)
        {
            return Err((INVALID, "group input buffer overlaps output buffer".into()));
        }
        if copy_archives {
            aggregate_bytes = aggregate_bytes
                .checked_add(GROUP_ENTRY_PREFIX_SIZE)
                .and_then(|n| n.checked_add(name_len))
                .and_then(|n| n.checked_add(archive_len))
                .filter(|&n| n <= MAX_PAYLOAD_BYTES)
                .ok_or_else(|| {
                    (
                        LIMIT,
                        "aggregate group snapshot exceeds 128 MiB limit".to_string(),
                    )
                })?;
        }
        items.push(item);
    }

    let mut out = Vec::with_capacity(count_usize);
    for item in items {
        if item.flags != 0 {
            return Err((INVALID, "group input flags must be 0".into()));
        }
        let name_len = item.name_len as usize;
        let archive_len = item.archive_len as usize;
        let name_slice = if name_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(item.name, name_len) }
        };
        let name = std::str::from_utf8(name_slice)
            .map_err(|_| (INVALID, "group name is not valid UTF-8".to_string()))?
            .to_string();
        let archive = if copy_archives {
            unsafe { std::slice::from_raw_parts(item.archive, archive_len) }.to_vec()
        } else {
            // Planner only uses UUID/index/name; keep a 1-byte sentinel after span preflight.
            vec![1u8]
        };
        out.push(GroupRecord {
            uuid: item.uuid,
            index: item.index,
            name,
            archive,
        });
    }
    Ok((out, true))
}

unsafe fn read_object_inputs(
    ptr: *const ObjectInputV1,
    count: u64,
    outputs: &[(usize, usize)],
) -> Result<(Vec<ObjectRecord>, bool), (i32, String)> {
    if count > MAX_OBJECTS as u64 {
        return Err((LIMIT, "object_count exceeds 100000".into()));
    }
    let count_usize = count as usize;
    if !span_is_valid(ptr, count_usize) {
        return Err((INVALID, "invalid objects pointer or alignment".into()));
    }
    let total_array_bytes = count_usize
        .checked_mul(std::mem::size_of::<ObjectInputV1>())
        .ok_or_else(|| (LIMIT, "object array size overflow".to_string()))?;
    if !check_no_output_overlap(outputs, ptr as usize, total_array_bytes) {
        return Err((INVALID, "objects array overlaps output buffer".into()));
    }

    let mut items = Vec::with_capacity(count_usize);
    let mut total_memberships = 0usize;
    for i in 0..count_usize {
        // SAFETY: `ptr` is valid, aligned, and non-overlapping for `count_usize` entries.
        let elem_ptr = unsafe { ptr.add(i) };
        let (abi, size) = unsafe {
            (
                std::ptr::read_unaligned(elem_ptr.cast::<u32>()),
                std::ptr::read_unaligned(elem_ptr.cast::<u32>().add(1)),
            )
        };
        if abi != ABI_VERSION || size != OBJECT_INPUT_SIZE {
            return Err((
                INVALID,
                "object input ABI version or record_size mismatch".into(),
            ));
        }
        let item = unsafe { std::ptr::read(elem_ptr) };
        if item.group_count > MAX_SLOTS as u64 {
            return Err((LIMIT, "object group_count exceeds slot limit".into()));
        }
        let g_count = item.group_count as usize;
        if !span_is_valid(item.groups, g_count) {
            return Err((INVALID, "invalid object groups span or alignment".into()));
        }
        let g_bytes = g_count.saturating_mul(std::mem::size_of::<i32>());
        if !check_no_output_overlap(outputs, item.groups as usize, g_bytes) {
            return Err((INVALID, "object groups span overlaps output buffer".into()));
        }
        total_memberships = total_memberships
            .checked_add(g_count)
            .filter(|&n| n <= MAX_TOTAL_MEMBERSHIPS)
            .ok_or_else(|| {
                (
                    LIMIT,
                    "aggregate object memberships exceed limit".to_string(),
                )
            })?;
        items.push(item);
    }

    let mut out = Vec::with_capacity(count_usize);
    for item in items {
        let g_count = item.group_count as usize;
        let groups = if g_count == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(item.groups, g_count) }.to_vec()
        };
        out.push(ObjectRecord {
            uuid: item.object_uuid,
            groups,
        });
    }
    Ok((out, true))
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_group_archive_abi() -> u32 {
    ABI_VERSION
}

/// Snapshot a document's group table (with exact ON_Group archives, UUID, index, name, userdata).
///
/// # Safety
/// `request` addresses one aligned `SnapshotRequestV1`; `token` addresses one aligned, writable u64
/// not overlapping any input or diagnostic buffer. No caller pointer is retained after return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_group_archive_snapshot_v1(
    request: *const SnapshotRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<SnapshotRequestV1>())
    {
        return INVALID;
    }
    let (abi, size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || size != SNAPSHOT_REQUEST_SIZE {
        return INVALID;
    }
    let req = unsafe { std::ptr::read(request) };
    let Ok(outputs) = validate_diag_outputs(
        token,
        None,
        req.error_buf,
        req.error_capacity,
        req.error_len,
    ) else {
        return INVALID;
    };
    if !check_no_output_overlap(&outputs, request as usize, SNAPSHOT_REQUEST_SIZE as usize) {
        return INVALID;
    }

    let mut disjoint = false;
    match catch_unwind(AssertUnwindSafe(|| -> Result<u64, (i32, String)> {
        let (groups, ok_disjoint) =
            unsafe { read_group_inputs(req.groups, req.group_count, &outputs, true) }?;
        disjoint = ok_disjoint;
        if req.flags != 0 || req.reserved != 0 {
            return Err((INVALID, "flags/reserved must be 0".into()));
        }
        global_store().snapshot(groups)
    })) {
        Ok(Ok(tok)) => {
            unsafe {
                *token = tok;
                if !req.error_len.is_null() {
                    *req.error_len = 0;
                }
            }
            OK
        }
        Ok(Err((status, msg))) => {
            if disjoint {
                unsafe { write_diag(req.error_buf, req.error_capacity, req.error_len, &msg) };
            }
            status
        }
        Err(_) => {
            if disjoint {
                unsafe {
                    write_diag(
                        req.error_buf,
                        req.error_capacity,
                        req.error_len,
                        "panic in snapshot",
                    )
                };
            }
            PANIC
        }
    }
}

/// Admit a target group archive snapshot and current document groups/objects, delegate
/// slot/hole/membership mapping to `narwhal_history_json` (`group_restore_plan`), refuse
/// dangling group references by object UUID, and emit replacement slots + C changed-object records.
///
/// # Safety
/// `request` addresses one aligned `ReplaceRequestV1`; `token` addresses one aligned, writable u64
/// not overlapping any input or diagnostic buffer. No caller pointer is retained after return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_group_archive_replace_v1(
    request: *const ReplaceRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<ReplaceRequestV1>())
    {
        return INVALID;
    }
    let (abi, size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || size != REPLACE_REQUEST_SIZE {
        return INVALID;
    }
    let req = unsafe { std::ptr::read(request) };
    let Ok(outputs) = validate_diag_outputs(
        token,
        Some(req.refused_object_uuid),
        req.error_buf,
        req.error_capacity,
        req.error_len,
    ) else {
        return INVALID;
    };
    if !check_no_output_overlap(&outputs, request as usize, REPLACE_REQUEST_SIZE as usize) {
        return INVALID;
    }

    let mut disjoint = false;
    match catch_unwind(AssertUnwindSafe(
        || -> Result<u64, (i32, Option<[u8; 16]>, String)> {
            let target_tok = if req.target_snapshot_token != 0 {
                if !req.target_archive.is_null() || req.target_archive_len != 0 {
                    return Err((
                        INVALID,
                        None,
                        "target_archive must be null/0 when target_snapshot_token is nonzero"
                            .into(),
                    ));
                }
                Some(req.target_snapshot_token)
            } else {
                None
            };

            let target_archive = if target_tok.is_none() {
                if req.target_archive.is_null() || req.target_archive_len == 0 {
                    return Err((
                        INVALID,
                        None,
                        "target_archive is required when target_snapshot_token is 0".into(),
                    ));
                }
                if req.target_archive_len > MAX_PAYLOAD_BYTES as u64 {
                    return Err((LIMIT, None, "target_archive exceeds payload limit".into()));
                }
                let len = req.target_archive_len as usize;
                if !span_is_valid(req.target_archive, len) {
                    return Err((INVALID, None, "invalid target_archive span".into()));
                }
                if !check_no_output_overlap(&outputs, req.target_archive as usize, len) {
                    return Err((
                        INVALID,
                        None,
                        "target_archive overlaps output buffer".into(),
                    ));
                }
                Some(unsafe { std::slice::from_raw_parts(req.target_archive, len) })
            } else {
                None
            };

            let (current_groups, g_disjoint) = unsafe {
                read_group_inputs(req.current_groups, req.current_group_count, &outputs, false)
            }
            .map_err(|(s, m)| (s, None, m))?;
            let (objects, o_disjoint) =
                unsafe { read_object_inputs(req.objects, req.object_count, &outputs) }
                    .map_err(|(s, m)| (s, None, m))?;
            disjoint = g_disjoint && o_disjoint;

            if req.flags != 0 || req.reserved != 0 {
                return Err((INVALID, None, "flags/reserved must be 0".into()));
            }

            global_store().replace(target_tok, target_archive, current_groups, objects)
        },
    )) {
        Ok(Ok(tok)) => {
            unsafe {
                *token = tok;
                if !req.error_len.is_null() {
                    *req.error_len = 0;
                }
            }
            OK
        }
        Ok(Err((status, refused_uuid, msg))) => {
            if disjoint {
                if let Some(uuid) = refused_uuid {
                    if !req.refused_object_uuid.is_null() {
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                uuid.as_ptr(),
                                req.refused_object_uuid,
                                16,
                            );
                        }
                    }
                }
                unsafe { write_diag(req.error_buf, req.error_capacity, req.error_len, &msg) };
            }
            status
        }
        Err(_) => {
            if disjoint {
                unsafe {
                    write_diag(
                        req.error_buf,
                        req.error_capacity,
                        req.error_len,
                        "panic in replace",
                    )
                };
            }
            PANIC
        }
    }
}

/// Read serialized snapshot or replacement bytes for `token` using caller-capacity semantics.
/// Insufficient capacity (including null/0 length query) leaves `output` untouched and returns
/// the required byte length (`>= 0`). Unknown/released/closing/error returns negated status.
///
/// # Safety
/// `output` must address `capacity` writable bytes, or be NULL when `capacity == 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_group_archive_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    match catch_unwind(AssertUnwindSafe(|| {
        global_store().read_into(token, output, capacity)
    })) {
        Ok(rc) => rc,
        Err(_) => -(PANIC as i64),
    }
}

/// Close-and-drain `token`: marks closing, cancels pending work, returns `BUSY` (5) without
/// freeing while active leases remain, and frees once leases reach 0.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_group_archive_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| global_store().release(token))) {
        Ok(rc) => rc,
        Err(_) => PANIC,
    }
}

/// Helper for Rust tests/callers to inspect a decoded replacement payload independently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedReplacementSlot {
    pub is_hole: bool,
    pub index: u32,
    pub uuid: [u8; 16],
    pub name: String,
    pub archive: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedChangedObject {
    pub uuid: [u8; 16],
    pub new_groups: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedReplacement {
    pub token: u64,
    pub hole_count: u64,
    pub slots: Vec<DecodedReplacementSlot>,
    pub changed_objects: Vec<DecodedChangedObject>,
}

pub fn decode_replacement_archive(bytes: &[u8]) -> Result<DecodedReplacement, (i32, String)> {
    if bytes.len() < REPLACE_HEADER_SIZE {
        return Err((
            INVALID,
            "replacement archive shorter than 48-byte header".into(),
        ));
    }
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err((LIMIT, "replacement archive exceeds payload limit".into()));
    }
    let abi = read_u32(bytes, 0).map_err(|s| (s, "truncated header".into()))?;
    let size = read_u32(bytes, 4).map_err(|s| (s, "truncated header".into()))?;
    let kind = read_u32(bytes, 8).map_err(|s| (s, "truncated header".into()))?;
    let flags = read_u32(bytes, 12).map_err(|s| (s, "truncated header".into()))?;
    let token = read_u64(bytes, 16).map_err(|s| (s, "truncated header".into()))?;
    let slot_count = read_u64(bytes, 24).map_err(|s| (s, "truncated header".into()))?;
    let hole_count = read_u64(bytes, 32).map_err(|s| (s, "truncated header".into()))?;
    let changed_count = read_u64(bytes, 40).map_err(|s| (s, "truncated header".into()))?;

    if abi != ABI_VERSION || size != REPLACE_HEADER_SIZE as u32 || kind != KIND_REPLACE_HEADER {
        return Err((
            INVALID,
            "invalid replacement header version/size/kind".into(),
        ));
    }
    if flags != 0 || token == 0 {
        return Err((INVALID, "invalid replacement header flags/token".into()));
    }
    if slot_count > MAX_SLOTS as u64 || changed_count > MAX_OBJECTS as u64 {
        return Err((LIMIT, "replacement header counts exceed limits".into()));
    }

    let mut at = REPLACE_HEADER_SIZE;
    let mut slots = Vec::with_capacity(slot_count as usize);
    let mut actual_holes = 0u64;
    for expected_idx in 0..slot_count {
        if bytes.len().saturating_sub(at) < REPLACE_SLOT_PREFIX_SIZE {
            return Err((INVALID, "truncated replacement slot record".into()));
        }
        let rec_abi = read_u32(bytes, at).map_err(|s| (s, "truncated slot".into()))?;
        let rec_size = read_u32(bytes, at + 4).map_err(|s| (s, "truncated slot".into()))?;
        let rec_kind = read_u32(bytes, at + 8).map_err(|s| (s, "truncated slot".into()))?;
        let rec_flags = read_u32(bytes, at + 12).map_err(|s| (s, "truncated slot".into()))?;
        let index = read_u32(bytes, at + 16).map_err(|s| (s, "truncated slot".into()))?;
        let reserved = read_u32(bytes, at + 20).map_err(|s| (s, "truncated slot".into()))?;
        let uuid_slice = bytes
            .get(at + 24..at + 40)
            .ok_or_else(|| (INVALID, "truncated slot UUID".to_string()))?;
        let uuid: [u8; 16] = uuid_slice
            .try_into()
            .map_err(|_| (INVALID, "invalid slot UUID".to_string()))?;
        let name_len =
            read_u64(bytes, at + 40).map_err(|s| (s, "truncated slot name_len".into()))?;
        let archive_len =
            read_u64(bytes, at + 48).map_err(|s| (s, "truncated slot archive_len".into()))?;
        if rec_abi != ABI_VERSION || rec_kind != KIND_REPLACE_SLOT || reserved != 0 {
            return Err((INVALID, "invalid replacement slot header".into()));
        }
        if (rec_flags & !SLOT_FLAG_HOLE) != 0 || u64::from(index) != expected_idx {
            return Err((INVALID, "invalid replacement slot flags/index".into()));
        }
        let is_hole = (rec_flags & SLOT_FLAG_HOLE) != 0;
        if is_hole {
            actual_holes += 1;
        }
        if name_len > MAX_NAME_BYTES as u64 || archive_len > MAX_ARCHIVE_BYTES as u64 {
            return Err((
                LIMIT,
                "replacement slot name or archive exceeds bounds".into(),
            ));
        }
        let expected_size = REPLACE_SLOT_PREFIX_SIZE
            .checked_add(name_len as usize)
            .and_then(|n| n.checked_add(archive_len as usize))
            .ok_or_else(|| (LIMIT, "replacement slot size overflow".to_string()))?;
        if rec_size as usize != expected_size {
            return Err((INVALID, "replacement slot record_size mismatch".into()));
        }
        let end = at
            .checked_add(expected_size)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| (INVALID, "truncated replacement slot payload".to_string()))?;
        let name_start = at + REPLACE_SLOT_PREFIX_SIZE;
        let name_end = name_start + name_len as usize;
        let name = std::str::from_utf8(
            bytes
                .get(name_start..name_end)
                .ok_or_else(|| (INVALID, "truncated slot name".to_string()))?,
        )
        .map_err(|_| (INVALID, "slot name is not valid UTF-8".to_string()))?
        .to_string();
        let archive = bytes
            .get(name_end..end)
            .ok_or_else(|| (INVALID, "truncated slot archive".to_string()))?
            .to_vec();
        slots.push(DecodedReplacementSlot {
            is_hole,
            index,
            uuid,
            name,
            archive,
        });
        at = end;
    }
    if actual_holes != hole_count {
        return Err((INVALID, "replacement hole_count mismatch".into()));
    }

    let mut changed_objects = Vec::with_capacity(changed_count as usize);
    for _ in 0..changed_count {
        if bytes.len().saturating_sub(at) < CHANGED_OBJECT_PREFIX_SIZE {
            return Err((INVALID, "truncated changed-object record".into()));
        }
        let rec_abi = read_u32(bytes, at).map_err(|s| (s, "truncated changed object".into()))?;
        let rec_size =
            read_u32(bytes, at + 4).map_err(|s| (s, "truncated changed object".into()))?;
        let rec_kind =
            read_u32(bytes, at + 8).map_err(|s| (s, "truncated changed object".into()))?;
        let rec_flags =
            read_u32(bytes, at + 12).map_err(|s| (s, "truncated changed object".into()))?;
        let uuid_slice = bytes
            .get(at + 16..at + 32)
            .ok_or_else(|| (INVALID, "truncated object UUID".to_string()))?;
        let uuid: [u8; 16] = uuid_slice
            .try_into()
            .map_err(|_| (INVALID, "invalid object UUID".to_string()))?;
        let new_count =
            read_u64(bytes, at + 32).map_err(|s| (s, "truncated group count".into()))?;
        if rec_abi != ABI_VERSION || rec_kind != KIND_CHANGED_OBJECT || rec_flags != 0 {
            return Err((INVALID, "invalid changed-object record header".into()));
        }
        if new_count > MAX_SLOTS as u64 {
            return Err((LIMIT, "changed-object group count exceeds limit".into()));
        }
        let expected_size = CHANGED_OBJECT_PREFIX_SIZE
            .checked_add((new_count as usize).saturating_mul(4))
            .ok_or_else(|| (LIMIT, "changed-object size overflow".to_string()))?;
        if rec_size as usize != expected_size {
            return Err((INVALID, "changed-object record_size mismatch".into()));
        }
        let end = at
            .checked_add(expected_size)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| (INVALID, "truncated changed-object groups".to_string()))?;
        let mut new_groups = Vec::with_capacity(new_count as usize);
        let mut pos = at + CHANGED_OBJECT_PREFIX_SIZE;
        for _ in 0..new_count {
            let raw = bytes
                .get(pos..pos + 4)
                .ok_or_else(|| (INVALID, "truncated group index".to_string()))?;
            let arr: [u8; 4] = raw
                .try_into()
                .map_err(|_| (INVALID, "invalid group index slice".to_string()))?;
            new_groups.push(i32::from_le_bytes(arr));
            pos += 4;
        }
        changed_objects.push(DecodedChangedObject { uuid, new_groups });
        at = end;
    }

    if at != bytes.len() {
        return Err((INVALID, "trailing bytes in replacement archive".into()));
    }
    Ok(DecodedReplacement {
        token,
        hole_count,
        slots,
        changed_objects,
    })
}

/// Apply decoded replacement slots and changed-object records to a slice of objects in Rust
/// (used to verify end-to-end membership coherence in tests alongside SDK verification).
pub fn apply_changed_objects(
    current_objects: &[ObjectRecord],
    replacement: &DecodedReplacement,
) -> Result<BTreeMap<[u8; 16], Vec<i32>>, (i32, String)> {
    let mut map: BTreeMap<[u8; 16], Vec<i32>> = current_objects
        .iter()
        .map(|o| (o.uuid, o.groups.clone()))
        .collect();
    for ch in &replacement.changed_objects {
        let entry = map.get_mut(&ch.uuid).ok_or_else(|| {
            (
                INVALID,
                "changed object missing from current objects".to_string(),
            )
        })?;
        *entry = ch.new_groups.clone();
    }
    let active_slots: BTreeSet<i32> = replacement
        .slots
        .iter()
        .filter(|s| !s.is_hole)
        .map(|s| s.index as i32)
        .collect();
    for groups in map.values() {
        for &g in groups {
            if !active_slots.contains(&g) {
                return Err((DANGLING_GROUP, format!("post-apply dangling group {g}")));
            }
        }
    }
    Ok(map)
}
