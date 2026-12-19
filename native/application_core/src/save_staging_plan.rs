// SPDX-License-Identifier: GPL-3.0-or-later

//! A1 save IO: native exact-master staging manifest and pack coordinator (#688).
//!
//! Stages owned exact-master bytes (supplied directly or copied from
//! `master_store`), frozen `document.3dm` bytes, canonical `masters/<uuid>.brep`
//! member mappings, SHA-256 digests, recipe bookkeeping, and immutable
//! `manifest.json` metadata under strict limits (`MAX_MASTERS`, `MAX_MASTER`,
//! `MAX_EXACT_TOTAL`, `MAX_MANIFEST`, `MAX_DOCUMENT`).
//!
//! When execution is requested, exact validation always runs BEFORE container
//! packing with no Rust locks held. Any validation failure or abort leaves the
//! target path untouched and cleans the private staging directory.

use crate::master_store::{self, ABSENT, CORRUPT, INVALID, LIMIT, OK, PANIC, POISONED};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::c_void,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

pub const ABI_VERSION: u32 = 1;

// Master input flags.
pub const MASTER_FLAG_HAS_VOLUME: u32 = 1 << 0;
pub const MASTER_FLAG_PROXY_ONLY: u32 = 1 << 1;
pub const MASTER_FLAG_RECIPE_REF: u32 = 1 << 2;
pub const MASTER_FLAG_USE_STORE: u32 = 1 << 3;
const MASTER_ALLOWED_FLAGS: u32 = MASTER_FLAG_HAS_VOLUME
    | MASTER_FLAG_PROXY_ONLY
    | MASTER_FLAG_RECIPE_REF
    | MASTER_FLAG_USE_STORE;

// Stage request flags.
pub const STAGE_FLAG_EXECUTE: u32 = 1 << 0;
pub const STAGE_FLAG_ASYNC: u32 = 1 << 1;
const STAGE_ALLOWED_FLAGS: u32 = STAGE_FLAG_EXECUTE | STAGE_FLAG_ASYNC;

// Serialized `read_v1` framing constants.
pub const HEADER_SIZE: usize = 120;
pub const MANIFEST_PREFIX_SIZE: usize = 16;
pub const MASTER_PREFIX_SIZE: usize = 160;
pub const KIND_MANIFEST: u32 = 1;
pub const KIND_MASTER: u32 = 2;
pub const READ_FLAG_HAS_VOLUME: u32 = 1 << 0;
pub const READ_FLAG_RECIPE_REF: u32 = 1 << 2;
pub const READ_FLAG_HAS_RECIPE: u32 = 1 << 4;

// Plan lifecycle states.
pub const STATE_STAGED: u32 = 1;
pub const STATE_VALIDATING: u32 = 2;
pub const STATE_PACKING: u32 = 3;
pub const STATE_PUBLISHED: u32 = 4;
pub const STATE_FAILED: u32 = 5;
pub const STATE_ABORTED: u32 = 6;
pub const STATE_PUBLISHING: u32 = 7;

// OURS: task-local coordinator status codes beyond shared `master_store` codes.
pub const BUSY: i32 = 15;
pub const VALIDATION_FAILED: i32 = 16;
pub const ABORTED: i32 = 17;
pub const PACK_FAILED: i32 = 18;
pub const DURABILITY_UNCERTAIN: i32 = 19;

// Document format & limit contracts matching `narwhal_document.py` / `document_compat.py` /
// `document_worker.py`.
const FORMAT_NAME: &str = "Narwhal 3D Document";
const SUMMARY_CODEC: &str = "schema1-v1";
const DOCUMENT_MEMBER: &str = "document.3dm";
const MASTER_ENCODING: &str = "OCCT BinTools";
const MAX_MANIFEST: usize = 16 * 1024 * 1024;
const MAX_MASTER: usize = 256 * 1024 * 1024;
const MAX_MASTERS: u64 = 10_000;
const MAX_EXACT_TOTAL: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DOCUMENT: usize = 512 * 1024 * 1024;
const MAX_OCCT_VERSION: usize = 128;
const MAX_PATH_BYTES: usize = 8192;
// OURS: bounded in-process plan & serialized read limits.
const MAX_PLANS: usize = 256;
const MAX_READ_BYTES: u64 = 512 * 1024 * 1024;

// Container v1 format constants matching `native/document_core/src/container.rs`.
const CONTAINER_MAGIC: [u8; 8] = *b"NARWHAL\0";
const CONTAINER_VERSION: u32 = 1;
const CONTAINER_HEADER_SIZE: u64 = 32;
const CONTAINER_ENTRY_FIXED_SIZE: u64 = 52;
const CONTAINER_MAX_ENTRIES: u32 = 10_000;
const CONTAINER_MAX_MEMBER_SIZE: u64 = 512 * 1024 * 1024;
const CONTAINER_MAX_SIZE: u64 = 4 * 1024 * 1024 * 1024;
const CONTAINER_COPY_CHUNK: usize = 64 * 1024;

const SHAPE_TYPES: [&str; 9] = [
    "TopoDS_Shape",
    "TopoDS_Compound",
    "TopoDS_CompSolid",
    "TopoDS_Solid",
    "TopoDS_Shell",
    "TopoDS_Face",
    "TopoDS_Wire",
    "TopoDS_Edge",
    "TopoDS_Vertex",
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub type ValidatorFn = Option<unsafe extern "C" fn(*const u8, usize, *mut c_void) -> i32>;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SaveStagingMasterV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub object_uuid: [u8; 16],
    pub flags: u32,
    pub shape_enum: i32,
    pub airtight: u8,
    pub reserved: [u8; 7],
    pub volume: f64,
    pub bounds: [f64; 6],
    pub master_bytes: *const u8,
    pub master_len: u64,
    pub wrapper_type: *const u8,
    pub wrapper_len: u64,
    pub face_types_json: *const u8,
    pub face_types_len: u64,
    pub recipe_json: *const u8,
    pub recipe_len: u64,
    pub store_key: *const u8,
    pub store_key_len: u64,
    pub store_generation: u64,
}

// SAFETY: Plain C descriptor copied at ABI entry under the caller's call-duration contract.
unsafe impl Send for SaveStagingMasterV1 {}
// SAFETY: Plain C descriptor; never shared across threads after input parsing.
unsafe impl Sync for SaveStagingMasterV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SaveStagingStageV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub bintools_format: u32,
    pub occt_version: *const u8,
    pub occt_version_len: u64,
    pub document_3dm: *const u8,
    pub document_3dm_len: u64,
    pub target_path: *const u8,
    pub target_path_len: u64,
    pub staging_parent: *const u8,
    pub staging_parent_len: u64,
    pub document_core_path: *const u8,
    pub document_core_path_len: u64,
    pub masters: *const SaveStagingMasterV1,
    pub master_count: u64,
    pub master_byte_len: u64,
    pub validator_cb: ValidatorFn,
    pub validator_user_data: *mut c_void,
}

// SAFETY: Copied on entry; raw pointers are consumed synchronously before spawning any worker.
unsafe impl Send for SaveStagingStageV1 {}
// SAFETY: Same as above.
unsafe impl Sync for SaveStagingStageV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SaveStagingStatusV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub state: u32,
    pub outcome_status: i32,
    pub closing: u32,
    pub abort_requested: u32,
    pub active_leases: u64,
    pub master_count: u64,
    pub exact_total_bytes: u64,
    pub manifest_bytes: u64,
    pub generation: u64,
}

const MASTER_STRUCT_SIZE: u32 = std::mem::size_of::<SaveStagingMasterV1>() as u32;
const STAGE_STRUCT_SIZE: u32 = std::mem::size_of::<SaveStagingStageV1>() as u32;
const STATUS_STRUCT_SIZE: u32 = std::mem::size_of::<SaveStagingStatusV1>() as u32;

#[derive(Clone, Copy)]
struct CallbackTarget {
    func: ValidatorFn,
    user_data: usize,
}

impl CallbackTarget {
    fn invoke(self, staging_dir: &Path) -> Result<(), i32> {
        let Some(func) = self.func else {
            return Ok(());
        };
        let Some(dir_str) = staging_dir.to_str() else {
            return Err(VALIDATION_FAILED);
        };
        // SAFETY: Caller contract guarantees `func` and `user_data` remain valid
        // until this callback completes; no Rust locks are held here.
        let rc = unsafe {
            func(
                dir_str.as_ptr(),
                dir_str.len(),
                self.user_data as *mut c_void,
            )
        };
        if rc == OK {
            Ok(())
        } else {
            Err(VALIDATION_FAILED)
        }
    }
}

/// Manifest record serialized with sorted field order matching `narwhal_document.py`.
#[derive(Serialize)]
struct ManifestRecord {
    airtight: bool,
    bounds: [f64; 6],
    face_types: BTreeMap<String, u64>,
    member: String,
    object_id: String,
    sha256: String,
    shape_enum: i32,
    volume: Option<f64>,
    wrapper_type: String,
}

#[derive(Serialize)]
struct Manifest<'a> {
    bintools_format: u32,
    document_member: &'static str,
    format: &'static str,
    master_encoding: &'static str,
    masters: &'a [ManifestRecord],
    occt_version: &'a str,
    schema: u32,
    summary_codec: &'static str,
}

struct OwnedMaster {
    object_uuid: [u8; 16],
    object_id: String,
    member_path: String,
    bytes: Arc<[u8]>,
    sha256: [u8; 32],
    sha256_hex: String,
    wrapper_type: String,
    shape_enum: i32,
    airtight: bool,
    volume: Option<f64>,
    bounds: [f64; 6],
    face_types: BTreeMap<String, u64>,
    recipe_json: Option<String>,
    recipe_ref_matches_member: bool,
}

struct FrozenPlanData {
    generation: u64,
    document_3dm: Arc<[u8]>,
    document_3dm_sha256: [u8; 32],
    manifest_json: Arc<[u8]>,
    manifest_sha256: [u8; 32],
    masters: Vec<OwnedMaster>,
    exact_total_bytes: u64,
    serialized_read: Arc<[u8]>,
}

struct PlanState {
    state: u32,
    outcome_status: i32,
    closing: bool,
    abort_requested: bool,
    active_leases: u64,
    cleaning: bool,
    staging_dir: Option<PathBuf>,
}

struct Plan {
    frozen: FrozenPlanData,
    mutable: Mutex<PlanState>,
}

struct PlanStore {
    next_token: u64,
    next_generation: u64,
    plans: HashMap<u64, Arc<Plan>>,
    pending_cleanup: Vec<PathBuf>,
}

static PLANS: OnceLock<Mutex<PlanStore>> = OnceLock::new();

fn lock_plans() -> Result<std::sync::MutexGuard<'static, PlanStore>, i32> {
    PLANS
        .get_or_init(|| {
            Mutex::new(PlanStore {
                next_token: 1,
                next_generation: 1,
                plans: HashMap::new(),
                pending_cleanup: Vec::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

fn queue_pending_cleanup(path: PathBuf) {
    if let Ok(mut store) = lock_plans()
        && store.pending_cleanup.len() < MAX_PLANS
    {
        store.pending_cleanup.push(path);
    }
}

fn drain_pending_cleanup() {
    let paths = {
        let Ok(mut store) = lock_plans() else {
            return;
        };
        std::mem::take(&mut store.pending_cleanup)
    };
    let mut failed = Vec::new();
    for path in paths {
        if !cleanup_staging_dir(&path) {
            failed.push(path);
        }
    }
    if !failed.is_empty()
        && let Ok(mut store) = lock_plans()
    {
        for path in failed {
            if store.pending_cleanup.len() < MAX_PLANS {
                store.pending_cleanup.push(path);
            }
        }
    }
}

fn lookup_plan(token: u64) -> Result<Arc<Plan>, i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let store = lock_plans()?;
    store.plans.get(&token).cloned().ok_or(ABSENT)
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

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn hex_lower(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn format_uuid_lower(bytes: &[u8; 16]) -> String {
    let mut out = String::with_capacity(36);
    for (idx, b) in bytes.iter().enumerate() {
        if matches!(idx, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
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

fn read_u8_span<'a>(ptr: *const u8, len: u64, max_len: usize) -> Result<&'a [u8], i32> {
    if len == 0 {
        return if ptr.is_null() {
            Ok(&[])
        } else {
            // Non-null 0-length slice is valid if aligned; return empty.
            Ok(&[])
        };
    }
    let len_usize = usize::try_from(len).map_err(|_| LIMIT)?;
    if len_usize > max_len {
        return Err(LIMIT);
    }
    if !span_is_valid(ptr, len_usize) {
        return Err(INVALID);
    }
    // SAFETY: Non-null, `len_usize <= isize::MAX`, and address range does not wrap.
    Ok(unsafe { std::slice::from_raw_parts(ptr, len_usize) })
}

fn read_utf8_no_nul(ptr: *const u8, len: u64, max_len: usize) -> Result<String, i32> {
    let raw = read_u8_span(ptr, len, max_len)?;
    let text = std::str::from_utf8(raw).map_err(|_| INVALID)?;
    if text.as_bytes().contains(&0) {
        return Err(INVALID);
    }
    Ok(text.to_owned())
}

fn parse_face_types(raw: &str) -> Result<BTreeMap<String, u64>, i32> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    let Some(obj) = value.as_object() else {
        return Err(INVALID);
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        if k.is_empty() || k.as_bytes().contains(&0) {
            return Err(INVALID);
        }
        let Some(count) = v.as_u64() else {
            return Err(INVALID);
        };
        out.insert(k.clone(), count);
    }
    Ok(out)
}

fn resolve_absolute_path(raw: &str) -> Result<PathBuf, i32> {
    std::path::absolute(Path::new(raw)).map_err(|_| INVALID)
}

fn validate_recipe_object(raw: &str) -> Result<String, i32> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    if !value.is_object() {
        return Err(INVALID);
    }
    Ok(raw.to_owned())
}

fn verify_recipe_ref_binding(
    recipe_json: Option<&str>,
    recipe_ref_matches_member: bool,
    master_sha_hex: &str,
) -> Result<(), i32> {
    let Some(raw) = recipe_json else {
        return if recipe_ref_matches_member {
            Err(INVALID)
        } else {
            Ok(())
        };
    };
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    let Some(obj) = value.as_object() else {
        return Err(INVALID);
    };
    let is_ref = obj.get("kind").and_then(|v| v.as_str()) == Some("native_master_ref");
    if recipe_ref_matches_member && !is_ref {
        return Err(INVALID);
    }
    if is_ref {
        let Some(ref_sha) = obj.get("sha256").and_then(|v| v.as_str()) else {
            return Err(INVALID);
        };
        if ref_sha != master_sha_hex {
            return Err(INVALID);
        }
    }
    Ok(())
}

fn check_master_overlap(
    token_addr: usize,
    token_len: usize,
    master: &SaveStagingMasterV1,
) -> Result<(), i32> {
    let spans = [
        (master.master_bytes, master.master_len),
        (master.wrapper_type, master.wrapper_len),
        (master.face_types_json, master.face_types_len),
        (master.recipe_json, master.recipe_len),
        (master.store_key, master.store_key_len),
    ];
    for (ptr, len) in spans {
        let len_usize = usize::try_from(len).map_err(|_| LIMIT)?;
        if ranges_overlap(token_addr, token_len, ptr as usize, len_usize) {
            return Err(INVALID);
        }
    }
    Ok(())
}

fn validate_directory_exists(path: &Path) -> Result<(), i32> {
    let meta = fs::symlink_metadata(path).map_err(|_| INVALID)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(INVALID);
    }
    Ok(())
}

fn serialize_read_payload(
    token: u64,
    document_3dm_sha256: &[u8; 32],
    manifest_sha256: &[u8; 32],
    parsed: &ParsedRequest,
) -> Result<Arc<[u8]>, i32> {
    let manifest_json = &parsed.manifest_json;
    let masters = &parsed.masters;
    let manifest_record_len = MANIFEST_PREFIX_SIZE
        .checked_add(manifest_json.len())
        .ok_or(LIMIT)?;
    let manifest_record_u32 = u32::try_from(manifest_record_len).map_err(|_| LIMIT)?;

    let mut total_bytes: u64 = (HEADER_SIZE as u64)
        .checked_add(manifest_record_len as u64)
        .ok_or(LIMIT)?;
    for m in masters {
        let recipe_len = m.recipe_json.as_ref().map_or(0, |r| r.len());
        let rec_len = (MASTER_PREFIX_SIZE as u64)
            .checked_add(m.member_path.len() as u64)
            .and_then(|n| n.checked_add(m.wrapper_type.len() as u64))
            .and_then(|n| n.checked_add(recipe_len as u64))
            .ok_or(LIMIT)?;
        if rec_len > u32::MAX as u64 {
            return Err(LIMIT);
        }
        total_bytes = total_bytes.checked_add(rec_len).ok_or(LIMIT)?;
    }
    if total_bytes > MAX_READ_BYTES {
        return Err(LIMIT);
    }
    let capacity = usize::try_from(total_bytes).map_err(|_| LIMIT)?;
    let mut out = Vec::with_capacity(capacity);

    // Header record (120 bytes).
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, HEADER_SIZE as u32);
    put_u64(&mut out, token);
    put_u32(&mut out, parsed.schema);
    put_u32(&mut out, parsed.bintools_format);
    put_u64(&mut out, masters.len() as u64);
    put_u64(&mut out, parsed.exact_total_bytes);
    put_u64(&mut out, parsed.document_3dm.len() as u64);
    put_u64(&mut out, manifest_json.len() as u64);
    out.extend_from_slice(document_3dm_sha256);
    out.extend_from_slice(manifest_sha256);

    // Manifest record.
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, manifest_record_u32);
    put_u32(&mut out, KIND_MANIFEST);
    put_u32(&mut out, 0);
    out.extend_from_slice(manifest_json);

    // Master records.
    for m in masters {
        let recipe_bytes = m.recipe_json.as_deref().unwrap_or("").as_bytes();
        let rec_size =
            (MASTER_PREFIX_SIZE + m.member_path.len() + m.wrapper_type.len() + recipe_bytes.len())
                as u32;
        let mut flags = 0u32;
        if m.volume.is_some() {
            flags |= READ_FLAG_HAS_VOLUME;
        }
        if m.recipe_ref_matches_member {
            flags |= READ_FLAG_RECIPE_REF;
        }
        if m.recipe_json.is_some() {
            flags |= READ_FLAG_HAS_RECIPE;
        }
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, rec_size);
        put_u32(&mut out, KIND_MASTER);
        put_u32(&mut out, flags);
        out.extend_from_slice(&m.object_uuid);
        put_i32(&mut out, m.shape_enum);
        out.push(u8::from(m.airtight));
        out.extend_from_slice(&[0u8; 3]);
        put_u64(&mut out, m.bytes.len() as u64);
        put_u64(&mut out, m.member_path.len() as u64);
        put_u64(&mut out, m.wrapper_type.len() as u64);
        put_u64(&mut out, recipe_bytes.len() as u64);
        put_u64(&mut out, m.volume.map_or(0u64, f64::to_bits));
        out.extend_from_slice(&m.sha256);
        for b in m.bounds {
            put_u64(&mut out, b.to_bits());
        }
        out.extend_from_slice(m.member_path.as_bytes());
        out.extend_from_slice(m.wrapper_type.as_bytes());
        out.extend_from_slice(recipe_bytes);
    }

    Ok(Arc::from(out))
}

struct ParsedRequest {
    execute: bool,
    async_exec: bool,
    bintools_format: u32,
    occt_version: String,
    document_3dm: Arc<[u8]>,
    target_path: Option<PathBuf>,
    staging_parent: Option<PathBuf>,
    document_core_path: Option<PathBuf>,
    masters: Vec<OwnedMaster>,
    exact_total_bytes: u64,
    schema: u32,
    manifest_json: Arc<[u8]>,
    callback: CallbackTarget,
}

fn parse_and_freeze_request(
    request: &SaveStagingStageV1,
    token_addr: usize,
) -> Result<ParsedRequest, i32> {
    if request.abi_version != ABI_VERSION || request.record_size != STAGE_STRUCT_SIZE {
        return Err(INVALID);
    }
    if (request.flags & !STAGE_ALLOWED_FLAGS) != 0 {
        return Err(INVALID);
    }
    let execute = (request.flags & STAGE_FLAG_EXECUTE) != 0;
    let async_exec = (request.flags & STAGE_FLAG_ASYNC) != 0;
    if async_exec && !execute {
        return Err(INVALID);
    }
    if !(1..=4).contains(&request.bintools_format) {
        return Err(INVALID);
    }

    // Validate token aliasing against stage-level spans.
    let token_len = std::mem::size_of::<u64>();
    for (ptr, len) in [
        (request.occt_version, request.occt_version_len),
        (request.document_3dm, request.document_3dm_len),
        (request.target_path, request.target_path_len),
        (request.staging_parent, request.staging_parent_len),
        (request.document_core_path, request.document_core_path_len),
    ] {
        let len_usize = usize::try_from(len).map_err(|_| LIMIT)?;
        if ranges_overlap(token_addr, token_len, ptr as usize, len_usize) {
            return Err(INVALID);
        }
    }

    let occt_version = read_utf8_no_nul(
        request.occt_version,
        request.occt_version_len,
        MAX_OCCT_VERSION,
    )?;
    if occt_version.is_empty() {
        return Err(INVALID);
    }

    if request.document_3dm_len == 0 {
        return Err(INVALID);
    }
    let doc_slice = read_u8_span(request.document_3dm, request.document_3dm_len, MAX_DOCUMENT)?;

    let target_str =
        read_utf8_no_nul(request.target_path, request.target_path_len, MAX_PATH_BYTES)?;
    let target_path = if target_str.is_empty() {
        None
    } else {
        Some(resolve_absolute_path(&target_str)?)
    };

    let staging_parent_str = read_utf8_no_nul(
        request.staging_parent,
        request.staging_parent_len,
        MAX_PATH_BYTES,
    )?;
    let staging_parent = if staging_parent_str.is_empty() {
        None
    } else {
        Some(resolve_absolute_path(&staging_parent_str)?)
    };

    let doc_core_str = read_utf8_no_nul(
        request.document_core_path,
        request.document_core_path_len,
        MAX_PATH_BYTES,
    )?;
    let document_core_path = if doc_core_str.is_empty() {
        None
    } else {
        Some(resolve_absolute_path(&doc_core_str)?)
    };

    if execute {
        let Some(target) = &target_path else {
            return Err(INVALID);
        };
        if target.file_name().is_none() {
            return Err(INVALID);
        }
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        let parent_check = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        validate_directory_exists(parent_check)?;
    }
    if let Some(parent) = &staging_parent {
        validate_directory_exists(parent)?;
    }

    // Validate masters array span.
    let master_struct_bytes = u64::from(MASTER_STRUCT_SIZE);
    let expected_byte_len = request
        .master_count
        .checked_mul(master_struct_bytes)
        .ok_or(LIMIT)?;
    if expected_byte_len != request.master_byte_len {
        return Err(INVALID);
    }
    if request.master_count > MAX_MASTERS {
        return Err(LIMIT);
    }
    if execute
        && request
            .master_count
            .checked_add(2)
            .is_none_or(|total| total > u64::from(CONTAINER_MAX_ENTRIES))
    {
        return Err(LIMIT);
    }
    let master_count_usize = usize::try_from(request.master_count).map_err(|_| LIMIT)?;
    let master_byte_len_usize = usize::try_from(expected_byte_len).map_err(|_| LIMIT)?;
    if !span_is_valid(request.masters, master_count_usize) {
        return Err(INVALID);
    }
    if ranges_overlap(
        token_addr,
        token_len,
        request.masters as usize,
        master_byte_len_usize,
    ) {
        return Err(INVALID);
    }

    let master_slice: &[SaveStagingMasterV1] = if master_count_usize == 0 {
        &[]
    } else {
        // SAFETY: Non-null, aligned, `master_count_usize * size_of` <= isize::MAX, no wrap.
        unsafe { std::slice::from_raw_parts(request.masters, master_count_usize) }
    };

    let mut seen_uuids: HashSet<[u8; 16]> = HashSet::with_capacity(master_count_usize);
    let mut masters: Vec<OwnedMaster> = Vec::with_capacity(master_count_usize);
    let mut exact_total_bytes: u64 = 0;
    let mut aggregate_face_bytes: usize = 0;
    let mut aggregate_recipe_bytes: u64 = 0;
    let mut refs_kept = false;

    for raw in master_slice {
        if raw.abi_version != ABI_VERSION || raw.record_size != MASTER_STRUCT_SIZE {
            return Err(INVALID);
        }
        if raw.reserved != [0u8; 7] {
            return Err(INVALID);
        }
        if (raw.flags & !MASTER_ALLOWED_FLAGS) != 0 {
            return Err(INVALID);
        }
        if (raw.flags & MASTER_FLAG_PROXY_ONLY) != 0 {
            // Never stage a display proxy as an exact master.
            return Err(INVALID);
        }
        if raw.object_uuid == [0u8; 16] || !seen_uuids.insert(raw.object_uuid) {
            return Err(INVALID);
        }
        if !(0..=8).contains(&raw.shape_enum) {
            return Err(INVALID);
        }
        if raw.airtight > 1 {
            return Err(INVALID);
        }
        let airtight = raw.airtight == 1;
        let has_volume = (raw.flags & MASTER_FLAG_HAS_VOLUME) != 0;
        if airtight && (!has_volume || !raw.volume.is_finite()) {
            return Err(INVALID);
        }
        if !airtight && has_volume {
            return Err(INVALID);
        }
        if !raw.bounds.iter().all(|v| v.is_finite()) {
            return Err(INVALID);
        }

        check_master_overlap(token_addr, token_len, raw)?;

        let face_raw = read_utf8_no_nul(raw.face_types_json, raw.face_types_len, MAX_MANIFEST)?;
        aggregate_face_bytes = aggregate_face_bytes
            .checked_add(face_raw.len())
            .filter(|n| *n <= MAX_MANIFEST)
            .ok_or(LIMIT)?;
        let face_types = parse_face_types(&face_raw)?;

        let caller_wrapper = read_utf8_no_nul(raw.wrapper_type, raw.wrapper_len, 64)?;
        let caller_recipe = if raw.recipe_len == 0 {
            None
        } else {
            let text = read_utf8_no_nul(raw.recipe_json, raw.recipe_len, MAX_MASTER)?;
            Some(validate_recipe_object(&text)?)
        };

        let use_store = (raw.flags & MASTER_FLAG_USE_STORE) != 0;
        let (owned_bytes, sha256, wrapper_type, recipe_json) = if use_store {
            if raw.master_len != 0 || raw.store_key_len == 0 {
                return Err(INVALID);
            }
            let key = read_utf8_no_nul(raw.store_key, raw.store_key_len, 256)?;
            // Enforce MAX_MASTER before copying or hashing under the global store lock,
            // pinning (bytes, wrapper, recipe) atomically and hashing outside the lock.
            let pinned = master_store::with_store(|s| {
                s.pin_checked(key.as_bytes(), raw.store_generation, MAX_MASTER)
            })?;
            let actual_digest = sha256_bytes(&pinned.data);
            if actual_digest != pinned.sha256 {
                return Err(CORRUPT);
            }
            let store_wrapper = pinned.wrapper.as_ref().to_owned();
            if !caller_wrapper.is_empty() && caller_wrapper != store_wrapper {
                return Err(INVALID);
            }
            let store_recipe = match pinned.recipe {
                Some(ref text) => Some(validate_recipe_object(text).map_err(|_| CORRUPT)?),
                None => None,
            };
            (
                pinned.data,
                pinned.sha256,
                store_wrapper,
                caller_recipe.or(store_recipe),
            )
        } else {
            if raw.master_len == 0 {
                return Err(INVALID);
            }
            let bytes = read_u8_span(raw.master_bytes, raw.master_len, MAX_MASTER)?;
            let digest = sha256_bytes(bytes);
            (
                Arc::<[u8]>::from(bytes),
                digest,
                caller_wrapper,
                caller_recipe,
            )
        };

        if !SHAPE_TYPES.contains(&wrapper_type.as_str()) {
            return Err(INVALID);
        }
        if owned_bytes.is_empty() || owned_bytes.len() > MAX_MASTER {
            return Err(if owned_bytes.is_empty() {
                INVALID
            } else {
                LIMIT
            });
        }
        exact_total_bytes = exact_total_bytes
            .checked_add(owned_bytes.len() as u64)
            .ok_or(LIMIT)?;
        if exact_total_bytes > MAX_EXACT_TOTAL {
            return Err(LIMIT);
        }

        let object_id = format_uuid_lower(&raw.object_uuid);
        let member_path = format!("masters/{object_id}.brep");
        let sha256_hex = hex_lower(&sha256);
        let recipe_ref_matches_member = (raw.flags & MASTER_FLAG_RECIPE_REF) != 0;
        verify_recipe_ref_binding(
            recipe_json.as_deref(),
            recipe_ref_matches_member,
            &sha256_hex,
        )?;
        if let Some(ref r) = recipe_json {
            aggregate_recipe_bytes = aggregate_recipe_bytes
                .checked_add(r.len() as u64)
                .filter(|n| *n <= MAX_READ_BYTES)
                .ok_or(LIMIT)?;
        }
        if recipe_ref_matches_member {
            refs_kept = true;
        }

        masters.push(OwnedMaster {
            object_uuid: raw.object_uuid,
            object_id,
            member_path,
            bytes: owned_bytes,
            sha256,
            sha256_hex,
            wrapper_type,
            shape_enum: raw.shape_enum,
            airtight,
            volume: if airtight { Some(raw.volume) } else { None },
            bounds: raw.bounds,
            face_types,
            recipe_json,
            recipe_ref_matches_member,
        });
    }

    let schema = if refs_kept { 2 } else { 1 };
    let manifest_records: Vec<ManifestRecord> = masters
        .iter()
        .map(|m| ManifestRecord {
            airtight: m.airtight,
            bounds: m.bounds,
            face_types: m.face_types.clone(),
            member: m.member_path.clone(),
            object_id: m.object_id.clone(),
            sha256: m.sha256_hex.clone(),
            shape_enum: m.shape_enum,
            volume: m.volume,
            wrapper_type: m.wrapper_type.clone(),
        })
        .collect();
    let manifest = Manifest {
        bintools_format: request.bintools_format,
        document_member: DOCUMENT_MEMBER,
        format: FORMAT_NAME,
        master_encoding: MASTER_ENCODING,
        masters: &manifest_records,
        occt_version: &occt_version,
        schema,
        summary_codec: SUMMARY_CODEC,
    };
    let mut manifest_vec = serde_json::to_vec(&manifest).map_err(|_| INVALID)?;
    manifest_vec.push(b'\n');
    if manifest_vec.len() > MAX_MANIFEST {
        return Err(LIMIT);
    }

    Ok(ParsedRequest {
        execute,
        async_exec,
        bintools_format: request.bintools_format,
        occt_version,
        document_3dm: Arc::from(doc_slice),
        target_path,
        staging_parent,
        document_core_path,
        masters,
        exact_total_bytes,
        schema,
        manifest_json: Arc::from(manifest_vec),
        callback: CallbackTarget {
            func: request.validator_cb,
            user_data: request.validator_user_data as usize,
        },
    })
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::DirBuilder::new().create(dir)
    }
}

fn create_staging_dir(parent: Option<&Path>) -> Result<PathBuf, i32> {
    let base = match parent {
        Some(p) => p.to_path_buf(),
        None => std::env::temp_dir(),
    };
    for _ in 0..128 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("narwhal-save-{}-{seq}", std::process::id()));
        match create_private_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(PACK_FAILED),
        }
    }
    Err(PACK_FAILED)
}

fn open_private_new_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), i32> {
    let mut file = open_private_new_file(path).map_err(|_| PACK_FAILED)?;
    file.write_all(bytes).map_err(|_| PACK_FAILED)?;
    file.flush().map_err(|_| PACK_FAILED)?;
    Ok(())
}

fn materialize_staging_dir(staging_dir: &Path, frozen: &FrozenPlanData) -> Result<(), i32> {
    let masters_dir = staging_dir.join("masters");
    fs::create_dir(&masters_dir).map_err(|_| PACK_FAILED)?;
    write_new_file(&staging_dir.join("document.3dm"), &frozen.document_3dm)?;
    for master in &frozen.masters {
        let path = masters_dir.join(format!("{}.brep", master.object_id));
        write_new_file(&path, &master.bytes)?;
    }
    write_new_file(&staging_dir.join("manifest.json"), &frozen.manifest_json)?;
    Ok(())
}

fn cleanup_staging_dir(path: &Path) -> bool {
    match fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn verify_staged_file(
    path: &Path,
    expected_len: usize,
    expected_sha: &[u8; 32],
) -> Result<(), i32> {
    let meta = fs::symlink_metadata(path).map_err(|_| VALIDATION_FAILED)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(VALIDATION_FAILED);
    }
    if meta.len() != expected_len as u64 {
        return Err(VALIDATION_FAILED);
    }
    let mut file = File::open(path).map_err(|_| VALIDATION_FAILED)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; CONTAINER_COPY_CHUNK];
    let mut total = 0usize;
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(VALIDATION_FAILED),
        };
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
        total = total.checked_add(n).ok_or(VALIDATION_FAILED)?;
        if total > expected_len {
            return Err(VALIDATION_FAILED);
        }
    }
    if total != expected_len {
        return Err(VALIDATION_FAILED);
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if &actual != expected_sha {
        return Err(VALIDATION_FAILED);
    }
    Ok(())
}

fn validate_staged(
    staging_dir: &Path,
    frozen: &FrozenPlanData,
    callback: CallbackTarget,
) -> Result<(), i32> {
    verify_staged_file(
        &staging_dir.join("document.3dm"),
        frozen.document_3dm.len(),
        &frozen.document_3dm_sha256,
    )?;
    verify_staged_file(
        &staging_dir.join("manifest.json"),
        frozen.manifest_json.len(),
        &frozen.manifest_sha256,
    )?;
    for master in &frozen.masters {
        let path = staging_dir
            .join("masters")
            .join(format!("{}.brep", master.object_id));
        verify_staged_file(&path, master.bytes.len(), &master.sha256)?;
    }
    callback.invoke(staging_dir)?;
    Ok(())
}

struct CandidateWorkspace {
    dir: PathBuf,
    candidate_path: PathBuf,
}

impl CandidateWorkspace {
    fn create(parent: &Path) -> Result<Self, i32> {
        for _ in 0..128 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!(".nw-pack-{}-{seq}", std::process::id()));
            match create_private_dir(&dir) {
                Ok(()) => {
                    let candidate_path = dir.join("candidate.narwhal");
                    return Ok(Self {
                        dir,
                        candidate_path,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(PACK_FAILED),
            }
        }
        Err(PACK_FAILED)
    }
}

impl Drop for CandidateWorkspace {
    fn drop(&mut self) {
        if !cleanup_staging_dir(&self.dir) {
            queue_pending_cleanup(self.dir.clone());
        }
    }
}

#[cfg(unix)]
fn set_private_file_permissions(path: &Path) -> Result<(), i32> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|_| PACK_FAILED)
}

#[cfg(not(unix))]
fn set_private_file_permissions(_path: &Path) -> Result<(), i32> {
    Ok(())
}

#[cfg(unix)]
fn sync_directory(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_dir: &Path) -> io::Result<()> {
    Ok(())
}

fn copy_verified_member(
    source_path: &Path,
    expected_size: u64,
    expected_sha: &[u8; 32],
    dest: &mut File,
    plan: Option<&Plan>,
) -> Result<(), i32> {
    let mut src = File::open(source_path).map_err(|_| PACK_FAILED)?;
    let meta = src.metadata().map_err(|_| PACK_FAILED)?;
    if !meta.is_file() || meta.len() != expected_size {
        return Err(PACK_FAILED);
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; CONTAINER_COPY_CHUNK];
    let mut remaining = expected_size;
    while remaining > 0 {
        if let Some(p) = plan
            && matches!(check_abort(p), Ok(true))
        {
            return Err(ABORTED);
        }
        let to_read = remaining.min(CONTAINER_COPY_CHUNK as u64) as usize;
        let Some(slice) = buf.get_mut(..to_read) else {
            return Err(PACK_FAILED);
        };
        let n = match src.read(slice) {
            Ok(0) => return Err(PACK_FAILED),
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(PACK_FAILED),
        };
        let Some(written_slice) = slice.get(..n) else {
            return Err(PACK_FAILED);
        };
        hasher.update(written_slice);
        dest.write_all(written_slice).map_err(|_| PACK_FAILED)?;
        remaining = remaining.checked_sub(n as u64).ok_or(PACK_FAILED)?;
    }
    let mut extra = [0u8; 1];
    if src.read(&mut extra).map_err(|_| PACK_FAILED)? != 0 {
        return Err(PACK_FAILED);
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if &actual != expected_sha {
        return Err(PACK_FAILED);
    }
    Ok(())
}

struct ContainerMember {
    member_path: String,
    disk_path: PathBuf,
    size: u64,
    sha256: [u8; 32],
    offset: u64,
}

fn prepare_native_candidate(
    staging_dir: &Path,
    target_path: &Path,
    frozen: &FrozenPlanData,
    plan: Option<&Plan>,
) -> Result<CandidateWorkspace, i32> {
    let mut members: Vec<ContainerMember> = Vec::with_capacity(frozen.masters.len() + 2);
    members.push(ContainerMember {
        member_path: "document.3dm".to_owned(),
        disk_path: staging_dir.join("document.3dm"),
        size: frozen.document_3dm.len() as u64,
        sha256: frozen.document_3dm_sha256,
        offset: 0,
    });
    members.push(ContainerMember {
        member_path: "manifest.json".to_owned(),
        disk_path: staging_dir.join("manifest.json"),
        size: frozen.manifest_json.len() as u64,
        sha256: frozen.manifest_sha256,
        offset: 0,
    });
    for master in &frozen.masters {
        members.push(ContainerMember {
            member_path: master.member_path.clone(),
            disk_path: staging_dir
                .join("masters")
                .join(format!("{}.brep", master.object_id)),
            size: master.bytes.len() as u64,
            sha256: master.sha256,
            offset: 0,
        });
    }
    members.sort_by(|a, b| a.member_path.cmp(&b.member_path));

    let entry_count = u32::try_from(members.len()).map_err(|_| LIMIT)?;
    if entry_count > CONTAINER_MAX_ENTRIES {
        return Err(LIMIT);
    }
    let mut table_size: u64 = 0;
    let mut payload_size: u64 = 0;
    for member in &members {
        if member.size > CONTAINER_MAX_MEMBER_SIZE {
            return Err(LIMIT);
        }
        let rec_size = CONTAINER_ENTRY_FIXED_SIZE
            .checked_add(member.member_path.len() as u64)
            .ok_or(LIMIT)?;
        table_size = table_size.checked_add(rec_size).ok_or(LIMIT)?;
        payload_size = payload_size.checked_add(member.size).ok_or(LIMIT)?;
    }
    if payload_size > CONTAINER_MAX_SIZE {
        return Err(LIMIT);
    }
    let payload_start = CONTAINER_HEADER_SIZE.checked_add(table_size).ok_or(LIMIT)?;
    let container_size = payload_start.checked_add(payload_size).ok_or(LIMIT)?;
    if container_size > CONTAINER_MAX_SIZE {
        return Err(LIMIT);
    }
    let mut next_offset = payload_start;
    for member in &mut members {
        member.offset = next_offset;
        next_offset = next_offset.checked_add(member.size).ok_or(LIMIT)?;
    }

    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    validate_directory_exists(parent)?;
    if target_path.file_name().is_none() {
        return Err(INVALID);
    }
    let workspace = CandidateWorkspace::create(parent)?;
    let mut temp_file =
        open_private_new_file(&workspace.candidate_path).map_err(|_| PACK_FAILED)?;

    temp_file
        .write_all(&CONTAINER_MAGIC)
        .map_err(|_| PACK_FAILED)?;
    temp_file
        .write_all(&CONTAINER_VERSION.to_le_bytes())
        .map_err(|_| PACK_FAILED)?;
    temp_file
        .write_all(&entry_count.to_le_bytes())
        .map_err(|_| PACK_FAILED)?;
    temp_file
        .write_all(&table_size.to_le_bytes())
        .map_err(|_| PACK_FAILED)?;
    temp_file
        .write_all(&payload_size.to_le_bytes())
        .map_err(|_| PACK_FAILED)?;

    for member in &members {
        let path_len = u32::try_from(member.member_path.len()).map_err(|_| LIMIT)?;
        temp_file
            .write_all(&path_len.to_le_bytes())
            .map_err(|_| PACK_FAILED)?;
        temp_file
            .write_all(member.member_path.as_bytes())
            .map_err(|_| PACK_FAILED)?;
        temp_file
            .write_all(&member.offset.to_le_bytes())
            .map_err(|_| PACK_FAILED)?;
        temp_file
            .write_all(&member.size.to_le_bytes())
            .map_err(|_| PACK_FAILED)?;
        temp_file
            .write_all(&member.sha256)
            .map_err(|_| PACK_FAILED)?;
    }

    for member in &members {
        copy_verified_member(
            &member.disk_path,
            member.size,
            &member.sha256,
            &mut temp_file,
            plan,
        )?;
    }

    temp_file.flush().map_err(|_| PACK_FAILED)?;
    temp_file.sync_all().map_err(|_| PACK_FAILED)?;
    drop(temp_file);
    Ok(workspace)
}

fn read_le_u32(file: &mut File) -> Result<u32, i32> {
    let mut b = [0u8; 4];
    file.read_exact(&mut b).map_err(|_| PACK_FAILED)?;
    Ok(u32::from_le_bytes(b))
}

fn read_le_u64(file: &mut File) -> Result<u64, i32> {
    let mut b = [0u8; 8];
    file.read_exact(&mut b).map_err(|_| PACK_FAILED)?;
    Ok(u64::from_le_bytes(b))
}

fn verify_candidate_container(
    candidate_path: &Path,
    frozen: &FrozenPlanData,
    plan: Option<&Plan>,
) -> Result<(), i32> {
    use std::io::{Seek, SeekFrom};

    let mut expected: BTreeMap<String, (u64, [u8; 32])> = BTreeMap::new();
    expected.insert(
        "document.3dm".to_owned(),
        (frozen.document_3dm.len() as u64, frozen.document_3dm_sha256),
    );
    expected.insert(
        "manifest.json".to_owned(),
        (frozen.manifest_json.len() as u64, frozen.manifest_sha256),
    );
    for m in &frozen.masters {
        expected.insert(m.member_path.clone(), (m.bytes.len() as u64, m.sha256));
    }

    let mut file = File::open(candidate_path).map_err(|_| PACK_FAILED)?;
    let file_len = file.metadata().map_err(|_| PACK_FAILED)?.len();
    if !(CONTAINER_HEADER_SIZE..=CONTAINER_MAX_SIZE).contains(&file_len) {
        return Err(PACK_FAILED);
    }
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).map_err(|_| PACK_FAILED)?;
    if magic != CONTAINER_MAGIC {
        return Err(PACK_FAILED);
    }
    if read_le_u32(&mut file)? != CONTAINER_VERSION {
        return Err(PACK_FAILED);
    }
    let entry_count = read_le_u32(&mut file)?;
    if entry_count as usize != expected.len() {
        return Err(PACK_FAILED);
    }
    let table_size = read_le_u64(&mut file)?;
    let payload_size = read_le_u64(&mut file)?;
    let payload_start = CONTAINER_HEADER_SIZE
        .checked_add(table_size)
        .ok_or(PACK_FAILED)?;
    let expected_total = payload_start.checked_add(payload_size).ok_or(PACK_FAILED)?;
    if expected_total != file_len {
        return Err(PACK_FAILED);
    }

    struct ParsedEntry {
        path: String,
        offset: u64,
        size: u64,
        digest: [u8; 32],
    }

    let mut parsed = Vec::with_capacity(entry_count as usize);
    let mut expected_offset = payload_start;
    let mut consumed_table_bytes = 0u64;
    let mut prev_path: Option<String> = None;
    for _ in 0..entry_count {
        let path_len = read_le_u32(&mut file)? as usize;
        if path_len == 0 || path_len > MAX_PATH_BYTES {
            return Err(PACK_FAILED);
        }
        consumed_table_bytes = consumed_table_bytes
            .checked_add(CONTAINER_ENTRY_FIXED_SIZE)
            .and_then(|n| n.checked_add(path_len as u64))
            .ok_or(PACK_FAILED)?;
        if consumed_table_bytes > table_size {
            return Err(PACK_FAILED);
        }
        let mut path_buf = vec![0u8; path_len];
        file.read_exact(&mut path_buf).map_err(|_| PACK_FAILED)?;
        let path = String::from_utf8(path_buf).map_err(|_| PACK_FAILED)?;
        if let Some(prev) = &prev_path
            && prev >= &path
        {
            return Err(PACK_FAILED);
        }
        prev_path = Some(path.clone());
        let offset = read_le_u64(&mut file)?;
        let size = read_le_u64(&mut file)?;
        let mut digest = [0u8; 32];
        file.read_exact(&mut digest).map_err(|_| PACK_FAILED)?;
        if offset != expected_offset {
            return Err(PACK_FAILED);
        }
        expected_offset = expected_offset.checked_add(size).ok_or(PACK_FAILED)?;
        let Some(&(exp_size, exp_sha)) = expected.get(&path) else {
            return Err(PACK_FAILED);
        };
        if size != exp_size || digest != exp_sha {
            return Err(PACK_FAILED);
        }
        parsed.push(ParsedEntry {
            path,
            offset,
            size,
            digest,
        });
    }
    if consumed_table_bytes != table_size {
        return Err(PACK_FAILED);
    }
    let table_end_pos = file.stream_position().map_err(|_| PACK_FAILED)?;
    if table_end_pos != payload_start {
        return Err(PACK_FAILED);
    }
    if expected_offset != file_len {
        return Err(PACK_FAILED);
    }
    if parsed.len() != expected.len() {
        return Err(PACK_FAILED);
    }
    let unique_paths: HashSet<&str> = parsed.iter().map(|e| e.path.as_str()).collect();
    if unique_paths.len() != expected.len() {
        return Err(PACK_FAILED);
    }

    let mut buf = [0u8; CONTAINER_COPY_CHUNK];
    for entry in parsed {
        file.seek(SeekFrom::Start(entry.offset))
            .map_err(|_| PACK_FAILED)?;
        let mut hasher = Sha256::new();
        let mut remaining = entry.size;
        while remaining > 0 {
            if let Some(p) = plan
                && matches!(check_abort(p), Ok(true))
            {
                return Err(ABORTED);
            }
            let chunk_len = remaining.min(CONTAINER_COPY_CHUNK as u64) as usize;
            let Some(slice) = buf.get_mut(..chunk_len) else {
                return Err(PACK_FAILED);
            };
            let n = match file.read(slice) {
                Ok(0) => return Err(PACK_FAILED),
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(PACK_FAILED),
            };
            let Some(read_slice) = slice.get(..n) else {
                return Err(PACK_FAILED);
            };
            hasher.update(read_slice);
            remaining = remaining.checked_sub(n as u64).ok_or(PACK_FAILED)?;
        }
        let actual: [u8; 32] = hasher.finalize().into();
        if actual != entry.digest {
            return Err(PACK_FAILED);
        }
    }
    Ok(())
}

fn wait_child_bounded(mut child: std::process::Child, plan: Option<&Plan>) -> Result<(), i32> {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        if let Some(p) = plan
            && matches!(check_abort(p), Ok(true))
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ABORTED);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(PACK_FAILED)
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PACK_FAILED);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PACK_FAILED);
            }
        }
    }
}

fn prepare_delegated_candidate(
    staging_dir: &Path,
    target_path: &Path,
    frozen: &FrozenPlanData,
    core_exe: &Path,
    plan: Option<&Plan>,
) -> Result<CandidateWorkspace, i32> {
    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    validate_directory_exists(parent)?;
    if target_path.file_name().is_none() {
        return Err(INVALID);
    }
    let workspace = CandidateWorkspace::create(parent)?;

    let mut cmd = Command::new(core_exe);
    cmd.env_clear()
        .arg("pack")
        .arg(staging_dir)
        .arg(&workspace.candidate_path);
    for var in [
        "PATH",
        "SYSTEMROOT",
        "COMSPEC",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "HOME",
        "USERPROFILE",
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
    ] {
        if let Some(val) = std::env::var_os(var) {
            cmd.env(var, val);
        }
    }
    let child = cmd.spawn().map_err(|_| PACK_FAILED)?;
    wait_child_bounded(child, plan)?;
    verify_candidate_container(&workspace.candidate_path, frozen, plan)?;
    set_private_file_permissions(&workspace.candidate_path)?;
    Ok(workspace)
}

fn prepare_pack_candidate(
    staging_dir: &Path,
    target_path: &Path,
    frozen: &FrozenPlanData,
    document_core_path: Option<&Path>,
    plan: Option<&Plan>,
) -> Result<CandidateWorkspace, i32> {
    if let Some(core_exe) = document_core_path {
        prepare_delegated_candidate(staging_dir, target_path, frozen, core_exe, plan)
    } else {
        prepare_native_candidate(staging_dir, target_path, frozen, plan)
    }
}

fn publish_from_workspace(workspace: CandidateWorkspace, target_path: &Path) -> Result<(), i32> {
    let _workspace = workspace;
    fs::rename(&_workspace.candidate_path, target_path).map_err(|_| PACK_FAILED)?;
    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if sync_directory(parent).is_err() {
        return Err(DURABILITY_UNCERTAIN);
    }
    Ok(())
}

fn commit_candidate(workspace: CandidateWorkspace, target_path: &Path) -> Result<(), i32> {
    publish_from_workspace(workspace, target_path)
}

fn finalize_error(plan: &Plan, fallback_err: i32) {
    if let Ok(mut guard) = plan.mutable.lock() {
        if guard.abort_requested || guard.closing {
            guard.state = STATE_ABORTED;
            guard.outcome_status = ABORTED;
        } else {
            guard.state = STATE_FAILED;
            guard.outcome_status = fallback_err;
        }
    }
}

fn commit_candidate_async(plan: &Plan, workspace: CandidateWorkspace, target_path: &Path) {
    {
        let Ok(mut state_guard) = plan.mutable.lock() else {
            return;
        };
        if state_guard.abort_requested || state_guard.closing || state_guard.state != STATE_PACKING
        {
            state_guard.state = STATE_ABORTED;
            state_guard.outcome_status = ABORTED;
            return;
        }
        // Claim STATE_PUBLISHING under lock so abort_v1 refuses, while keeping
        // the lease active; release the mutex before slow filesystem work.
        state_guard.state = STATE_PUBLISHING;
    }
    let result = publish_from_workspace(workspace, target_path);
    if let Ok(mut state_guard) = plan.mutable.lock() {
        match result {
            Ok(()) => {
                state_guard.state = STATE_PUBLISHED;
                state_guard.outcome_status = OK;
            }
            Err(DURABILITY_UNCERTAIN) => {
                state_guard.state = STATE_PUBLISHED;
                state_guard.outcome_status = DURABILITY_UNCERTAIN;
            }
            Err(err) => {
                state_guard.state = STATE_FAILED;
                state_guard.outcome_status = err;
            }
        }
    }
}

fn try_enter_validating(plan: &Plan) -> Result<bool, i32> {
    let mut guard = plan.mutable.lock().map_err(|_| POISONED)?;
    if guard.abort_requested || guard.closing || guard.state != STATE_STAGED {
        guard.state = STATE_ABORTED;
        guard.outcome_status = ABORTED;
        return Ok(false);
    }
    guard.state = STATE_VALIDATING;
    guard.outcome_status = OK;
    Ok(true)
}

fn try_enter_packing(plan: &Plan) -> Result<bool, i32> {
    let mut guard = plan.mutable.lock().map_err(|_| POISONED)?;
    if guard.abort_requested || guard.closing || guard.state != STATE_VALIDATING {
        guard.state = STATE_ABORTED;
        guard.outcome_status = ABORTED;
        return Ok(false);
    }
    guard.state = STATE_PACKING;
    Ok(true)
}

fn check_abort(plan: &Plan) -> Result<bool, i32> {
    let guard = plan.mutable.lock().map_err(|_| POISONED)?;
    Ok(guard.abort_requested || guard.closing)
}

fn run_pipeline_sync(
    staging_dir: &Path,
    target_path: &Path,
    frozen: &FrozenPlanData,
    document_core_path: Option<&Path>,
    callback: CallbackTarget,
) -> (Result<(), i32>, bool) {
    // Validation MUST precede container publication.
    let val = validate_staged(staging_dir, frozen, callback);
    if let Err(err) = val {
        let cleaned = cleanup_staging_dir(staging_dir);
        return (Err(err), cleaned);
    }
    let packed =
        match prepare_pack_candidate(staging_dir, target_path, frozen, document_core_path, None) {
            Ok(guard) => commit_candidate(guard, target_path),
            Err(err) => Err(err),
        };
    let cleaned = cleanup_staging_dir(staging_dir);
    (packed, cleaned)
}

fn run_pipeline_async(
    plan: &Arc<Plan>,
    staging_dir: &Path,
    target_path: &Path,
    document_core_path: Option<&Path>,
    callback: CallbackTarget,
) {
    struct LeaseGuard {
        plan: Arc<Plan>,
        staging_dir: PathBuf,
    }
    impl Drop for LeaseGuard {
        fn drop(&mut self) {
            let cleaned = cleanup_staging_dir(&self.staging_dir);
            if let Ok(mut guard) = self.plan.mutable.lock() {
                if cleaned {
                    guard.staging_dir = None;
                }
                guard.active_leases = guard.active_leases.saturating_sub(1);
                if matches!(
                    guard.state,
                    STATE_STAGED | STATE_VALIDATING | STATE_PACKING | STATE_PUBLISHING
                ) {
                    guard.state = if guard.abort_requested || guard.closing {
                        STATE_ABORTED
                    } else {
                        STATE_FAILED
                    };
                    if guard.outcome_status == OK {
                        guard.outcome_status = if guard.state == STATE_ABORTED {
                            ABORTED
                        } else {
                            PACK_FAILED
                        };
                    }
                }
            }
        }
    }

    let _lease_guard = LeaseGuard {
        plan: plan.clone(),
        staging_dir: staging_dir.to_path_buf(),
    };

    if !matches!(try_enter_validating(plan), Ok(true)) {
        return;
    }

    // Run exact validation with ZERO Rust locks held.
    let validation = validate_staged(staging_dir, &plan.frozen, callback);
    if let Err(err) = validation {
        finalize_error(plan, err);
        return;
    }

    if !matches!(try_enter_packing(plan), Ok(true)) {
        return;
    }

    // Prepare candidate container with ZERO Rust locks held.
    let candidate = match prepare_pack_candidate(
        staging_dir,
        target_path,
        &plan.frozen,
        document_core_path,
        Some(plan),
    ) {
        Ok(guard) => guard,
        Err(err) => {
            finalize_error(plan, err);
            return;
        }
    };

    commit_candidate_async(plan, candidate, target_path);
}

fn reserve_plan_slot(token: u64, plan: Arc<Plan>) -> Result<(), i32> {
    let mut store = lock_plans()?;
    if store.plans.len() >= MAX_PLANS {
        return Err(LIMIT);
    }
    store.plans.insert(token, plan);
    Ok(())
}

fn unreserve_plan_slot(token: u64, plan: &Arc<Plan>) {
    if let Ok(mut store) = lock_plans()
        && let Some(existing) = store.plans.get(&token)
        && Arc::ptr_eq(existing, plan)
    {
        store.plans.remove(&token);
    }
}

fn stage_impl(request: &SaveStagingStageV1, token_addr: usize) -> Result<u64, i32> {
    drain_pending_cleanup();
    let parsed = parse_and_freeze_request(request, token_addr)?;
    let _ = parsed.occt_version.as_str();

    let (token, generation) = {
        let mut store = lock_plans()?;
        if store.plans.len() >= MAX_PLANS {
            return Err(LIMIT);
        }
        let mut tok = store.next_token;
        while tok == 0 || store.plans.contains_key(&tok) {
            tok = tok.checked_add(1).ok_or(LIMIT)?;
        }
        let generation = store.next_generation;
        store.next_token = tok.checked_add(1).ok_or(LIMIT)?;
        store.next_generation = generation.checked_add(1).ok_or(LIMIT)?;
        (tok, generation)
    };

    let doc_sha = sha256_bytes(&parsed.document_3dm);
    let manifest_sha = sha256_bytes(&parsed.manifest_json);
    let serialized_read = serialize_read_payload(token, &doc_sha, &manifest_sha, &parsed)?;

    let frozen = FrozenPlanData {
        generation,
        document_3dm: parsed.document_3dm,
        document_3dm_sha256: doc_sha,
        manifest_json: parsed.manifest_json,
        manifest_sha256: manifest_sha,
        masters: parsed.masters,
        exact_total_bytes: parsed.exact_total_bytes,
        serialized_read,
    };

    if parsed.execute {
        let Some(target_path) = parsed.target_path else {
            return Err(INVALID);
        };
        let staging_dir = create_staging_dir(parsed.staging_parent.as_deref())?;
        if let Err(err) = materialize_staging_dir(&staging_dir, &frozen) {
            if !cleanup_staging_dir(&staging_dir) {
                queue_pending_cleanup(staging_dir);
            }
            return Err(err);
        }

        if !parsed.async_exec {
            // Reserve the plan slot BEFORE validation/publication so a concurrent
            // caller cannot exhaust `MAX_PLANS` after `target_path` is replaced.
            let plan = Arc::new(Plan {
                frozen,
                mutable: Mutex::new(PlanState {
                    state: STATE_VALIDATING,
                    outcome_status: OK,
                    closing: false,
                    abort_requested: false,
                    active_leases: 1,
                    cleaning: false,
                    staging_dir: Some(staging_dir.clone()),
                }),
            });
            if let Err(err) = reserve_plan_slot(token, plan.clone()) {
                if !cleanup_staging_dir(&staging_dir) {
                    queue_pending_cleanup(staging_dir);
                }
                return Err(err);
            }
            let (sync_result, cleaned) = run_pipeline_sync(
                &staging_dir,
                &target_path,
                &plan.frozen,
                parsed.document_core_path.as_deref(),
                parsed.callback,
            );
            match sync_result {
                Ok(()) => {
                    if let Ok(mut guard) = plan.mutable.lock() {
                        guard.state = STATE_PUBLISHED;
                        guard.outcome_status = OK;
                        guard.active_leases = 0;
                        if cleaned {
                            guard.staging_dir = None;
                        }
                    }
                    Ok(token)
                }
                Err(err) => {
                    unreserve_plan_slot(token, &plan);
                    if !cleaned {
                        queue_pending_cleanup(staging_dir);
                    }
                    Err(err)
                }
            }
        } else {
            let plan = Arc::new(Plan {
                frozen,
                mutable: Mutex::new(PlanState {
                    state: STATE_STAGED,
                    outcome_status: OK,
                    closing: false,
                    abort_requested: false,
                    active_leases: 1,
                    cleaning: false,
                    staging_dir: Some(staging_dir.clone()),
                }),
            });
            if let Err(err) = reserve_plan_slot(token, plan.clone()) {
                if !cleanup_staging_dir(&staging_dir) {
                    queue_pending_cleanup(staging_dir);
                }
                return Err(err);
            }

            let worker_plan = plan.clone();
            let worker_stage = staging_dir.clone();
            let worker_target = target_path;
            let worker_core = parsed.document_core_path;
            let callback = parsed.callback;
            let spawned = thread::Builder::new()
                .name(format!("narwhal-save-stage-{token}"))
                .spawn(move || {
                    run_pipeline_async(
                        &worker_plan,
                        &worker_stage,
                        &worker_target,
                        worker_core.as_deref(),
                        callback,
                    );
                });
            if spawned.is_err() {
                unreserve_plan_slot(token, &plan);
                if !cleanup_staging_dir(&staging_dir) {
                    queue_pending_cleanup(staging_dir);
                }
                return Err(PACK_FAILED);
            }
            Ok(token)
        }
    } else {
        let plan = Arc::new(Plan {
            frozen,
            mutable: Mutex::new(PlanState {
                state: STATE_STAGED,
                outcome_status: OK,
                closing: false,
                abort_requested: false,
                active_leases: 0,
                cleaning: false,
                staging_dir: None,
            }),
        });
        reserve_plan_slot(token, plan)?;
        Ok(token)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_save_staging_plan_abi() -> u32 {
    ABI_VERSION
}

/// Stage and freeze exact-master save inputs, optionally executing
/// validation-before-pack onto `target_path`.
///
/// On success writes a nonzero token to `*token`; on any failure `*token` is
/// untouched and no plan is retained.
///
/// # Safety
/// `request` must address one aligned `SaveStagingStageV1`; every input span
/// must be valid for the duration of this call; `token` must address one
/// aligned writable `u64` that does not overlap `request` or any input span.
/// When `STAGE_FLAG_ASYNC` is set with a non-null `validator_cb`,
/// `validator_user_data` must remain valid until the validation callback
/// finishes (`release_v1` returns `OK`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_staging_plan_stage_v1(
    request: *const SaveStagingStageV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<SaveStagingStageV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    let request_addr = request as usize;
    let token_addr = token as usize;
    if ranges_overlap(
        token_addr,
        std::mem::size_of::<u64>(),
        request_addr,
        STAGE_STRUCT_SIZE as usize,
    ) {
        return INVALID;
    }
    // Read ABI header unaligned before trusting the rest of the struct.
    // SAFETY: Non-null pointer; `read_unaligned` forms no typed reference.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != STAGE_STRUCT_SIZE {
        return INVALID;
    }
    // SAFETY: Non-null, aligned, and `abi_version`/`record_size` match `SaveStagingStageV1`.
    let copied_request = unsafe { std::ptr::read(request) };
    match catch_unwind(AssertUnwindSafe(|| stage_impl(&copied_request, token_addr))) {
        Ok(Ok(value)) => {
            // SAFETY: Caller supplied an aligned, exclusive writable `u64`.
            unsafe { *token = value };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Query current lifecycle status and immutable totals of staging plan `token`.
///
/// Caller must initialize `status_out->abi_version = 1` and
/// `status_out->record_size = sizeof(SaveStagingStatusV1)`. On any failure
/// `status_out` is left untouched.
///
/// # Safety
/// `status_out` must address one aligned, writable `SaveStagingStatusV1`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_staging_plan_status_v1(
    token: u64,
    status_out: *mut SaveStagingStatusV1,
) -> i32 {
    if status_out.is_null()
        || !(status_out as usize).is_multiple_of(std::mem::align_of::<SaveStagingStatusV1>())
    {
        return INVALID;
    }
    // SAFETY: Non-null pointer; `read_unaligned` forms no typed reference.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(status_out.cast::<u32>()),
            std::ptr::read_unaligned(status_out.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != STATUS_STRUCT_SIZE {
        return INVALID;
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<SaveStagingStatusV1, i32> {
        let plan = lookup_plan(token)?;
        let guard = plan.mutable.lock().map_err(|_| POISONED)?;
        Ok(SaveStagingStatusV1 {
            abi_version: ABI_VERSION,
            record_size: STATUS_STRUCT_SIZE,
            state: guard.state,
            outcome_status: guard.outcome_status,
            closing: u32::from(guard.closing),
            abort_requested: u32::from(guard.abort_requested),
            active_leases: guard.active_leases,
            master_count: plan.frozen.masters.len() as u64,
            exact_total_bytes: plan.frozen.exact_total_bytes,
            manifest_bytes: plan.frozen.manifest_json.len() as u64,
            generation: plan.frozen.generation,
        })
    }));
    match result {
        Ok(Ok(snapshot)) => {
            // SAFETY: Caller supplied an aligned, exclusive writable `SaveStagingStatusV1`.
            unsafe { std::ptr::write(status_out, snapshot) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read the immutable serialized staging records for `token`.
///
/// Returns required byte length, copying into `output` ONLY when
/// `required <= capacity`. Insufficient capacity (including `output == NULL`
/// with `capacity == 0`) leaves `output` byte-for-byte untouched. Unknown or
/// released token returns negated `ABSENT` (`-1`).
///
/// # Safety
/// `output` must address `capacity` writable bytes (or be NULL with
/// `capacity == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_save_staging_plan_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Arc<[u8]>, i32> {
        let plan = lookup_plan(token)?;
        Ok(plan.frozen.serialized_read.clone())
    }));
    match result {
        Ok(Ok(bytes)) => {
            if bytes.len() <= capacity && !bytes.is_empty() {
                // SAFETY: `output` is non-null (`capacity >= bytes.len() > 0`) and
                // addresses at least `bytes.len()` writable bytes.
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

/// Request cancellation of a staged or in-flight staging plan before container
/// publication. Refuses `INVALID` (`3`) if already `PUBLISHED`.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_save_staging_plan_abort_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let plan = lookup_plan(token)?;
        let staged_dir_to_clean = {
            let mut guard = plan.mutable.lock().map_err(|_| POISONED)?;
            match guard.state {
                STATE_PUBLISHED | STATE_PUBLISHING => return Err(INVALID),
                STATE_STAGED => {
                    guard.abort_requested = true;
                    guard.state = STATE_ABORTED;
                    guard.outcome_status = ABORTED;
                    if guard.active_leases > 0 || guard.cleaning {
                        None
                    } else if let Some(dir) = guard.staging_dir.take() {
                        guard.cleaning = true;
                        Some(dir)
                    } else {
                        None
                    }
                }
                STATE_VALIDATING | STATE_PACKING => {
                    guard.abort_requested = true;
                    None
                }
                STATE_FAILED | STATE_ABORTED => None,
                _ => return Err(CORRUPT),
            }
        };
        if let Some(dir) = staged_dir_to_clean {
            let cleaned = cleanup_staging_dir(&dir);
            if let Ok(mut guard) = plan.mutable.lock() {
                guard.cleaning = false;
                if !cleaned && guard.staging_dir.is_none() {
                    guard.staging_dir = Some(dir);
                }
            }
        }
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Close and drain `token`, freeing it once `active_leases == 0`.
///
/// Marks `closing = true` and `abort_requested = true` so pending work cancels
/// and new acquisitions are rejected. If `active_leases > 0`, retains the plan
/// and returns `BUSY` (`15`): caller must retain and retry `release_v1`.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_save_staging_plan_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        drain_pending_cleanup();
        let plan = lookup_plan(token)?;
        let (busy, staging_to_clean) = {
            let mut guard = plan.mutable.lock().map_err(|_| POISONED)?;
            guard.closing = true;
            guard.abort_requested = true;
            if guard.active_leases > 0 || guard.cleaning {
                (true, None)
            } else {
                if guard.state == STATE_STAGED {
                    guard.state = STATE_ABORTED;
                    guard.outcome_status = ABORTED;
                }
                if let Some(dir) = guard.staging_dir.take() {
                    guard.cleaning = true;
                    (false, Some(dir))
                } else {
                    (false, None)
                }
            }
        };
        if busy {
            return Err(BUSY);
        }
        if let Some(dir) = staging_to_clean {
            let cleaned = cleanup_staging_dir(&dir);
            if let Ok(mut guard) = plan.mutable.lock() {
                guard.cleaning = false;
                if !cleaned && guard.staging_dir.is_none() {
                    guard.staging_dir = Some(dir);
                }
            }
            if !cleaned {
                return Err(BUSY);
            }
        }
        let mut store = lock_plans()?;
        let Some(current) = store.plans.get(&token) else {
            return Err(ABSENT);
        };
        if !Arc::ptr_eq(current, &plan) {
            return Err(ABSENT);
        }
        {
            let guard = plan.mutable.lock().map_err(|_| POISONED)?;
            if guard.active_leases > 0 || guard.cleaning || guard.staging_dir.is_some() {
                return Err(BUSY);
            }
        }
        store.plans.remove(&token);
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}
