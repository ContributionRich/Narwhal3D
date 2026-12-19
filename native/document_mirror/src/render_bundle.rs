// SPDX-License-Identifier: GPL-3.0-or-later
//! Historical render tables: exact content-tree and RDK XML bundle service (#672, OURS policy).
//!
//! Owns the bounded manifest schema, canonical validation, generation-tagged token/lease store,
//! lock-free SDK callback dispatch, cancellation, and close-and-drain lifecycle. All openNURBS
//! SDK calls remain in C++ glue (`render_bundle.cpp`).

use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
};

pub const ABI_VERSION: u32 = 1;

pub const NRB_OK: i32 = 0;
pub const NRB_ABSENT: i32 = 1;
pub const NRB_STALE: i32 = 2;
pub const NRB_INVALID: i32 = 3;
pub const NRB_BUSY: i32 = 5;
pub const NRB_LIMIT: i32 = 6;
pub const NRB_CORRUPT: i32 = 7;
pub const NRB_USERDATA: i32 = 8;
pub const NRB_CLOSED: i32 = 9;
pub const NRB_CANCELLED: i32 = 10;
pub const NRB_PANIC: i32 = 11;
pub const NRB_POISONED: i32 = 12;
pub const NRB_NO_BACKEND: i32 = 13;

// OURS: bounded admission limits for historical render table extraction and replacement.
pub const NRB_MAX_BUNDLES: usize = 4096;
pub const NRB_MAX_CONTENTS: usize = 65536;
pub const NRB_MAX_CHILDREN_PER_CONTENT: usize = 4096;
pub const NRB_MAX_TREE_DEPTH: u32 = 64;
pub const NRB_MAX_NAME_BYTES: usize = 65536;
pub const NRB_MAX_XML_BYTES: usize = 64 * 1024 * 1024;
pub const NRB_MAX_ARCHIVE_BYTES: usize = 256 * 1024 * 1024;
pub const NRB_MAX_BUNDLE_BYTES: usize = 256 * 1024 * 1024;
// OURS: service-wide byte cap across all live bundles + active reservations (2x max single bundle).
pub const NRB_MAX_TOTAL_BUNDLE_BYTES: usize = 512 * 1024 * 1024;
const NRB_MAX_XML_NESTING: usize = 512;

pub const NRB_RECORD_BUNDLE_HEADER: u32 = 1;
pub const NRB_RECORD_CONTENT: u32 = 2;
pub const NRB_RECORD_CHILD_NODE: u32 = 3;
pub const NRB_RECORD_RDK_XML: u32 = 4;
pub const NRB_RECORD_ARCHIVE: u32 = 5;

pub const NRB_CONTENT_MATERIAL: u32 = 1;
pub const NRB_CONTENT_ENVIRONMENT: u32 = 2;
pub const NRB_CONTENT_TEXTURE: u32 = 3;

pub const NRB_HEADER_HAS_ARCHIVE: u32 = 1;
pub const NRB_FLAG_NAME_IS_SET: u32 = 1;
pub const NRB_FLAG_HAS_USERDATA: u32 = 2;

pub const NRB_EXTRACT_ARCHIVE: u32 = 0;
pub const NRB_EXTRACT_DIRECT_MANIFEST: u32 = 1;

pub const HEADER_SIZE: usize = 48;
pub const CONTENT_PREFIX_SIZE: usize = 56;
pub const CHILD_PREFIX_SIZE: usize = 48;
pub const RDK_XML_PREFIX_SIZE: usize = 24;
pub const ARCHIVE_PREFIX_SIZE: usize = 56;

pub type EmitFn = Option<unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32>;
pub type SdkExtractFn =
    Option<unsafe extern "C" fn(*mut c_void, *const u8, usize, EmitFn, *mut c_void) -> i32>;
pub type SdkReplaceFn = Option<
    unsafe extern "C" fn(
        *mut c_void,
        *const u8,
        usize,
        *const u8,
        usize,
        EmitFn,
        *mut c_void,
    ) -> i32,
>;

#[repr(C)]
pub struct SdkOpsV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub extract: SdkExtractFn,
    pub replace: SdkReplaceFn,
    pub sdk_ctx: *mut c_void,
}

// SAFETY: raw function pointers and opaque caller context are only forwarded under the caller's
// thread-safety contract when registered through `narwhal_render_bundle_register_sdk_v1`.
unsafe impl Send for SdkOpsV1 {}
unsafe impl Sync for SdkOpsV1 {}

#[repr(C)]
pub struct ExtractRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub input_bytes: *const u8,
    pub input_len: u64,
    pub sdk_extract: SdkExtractFn,
    pub sdk_ctx: *mut c_void,
}

// SAFETY: plain C ABI POD; input pointer is copied/borrowed only for the synchronous call.
unsafe impl Send for ExtractRequestV1 {}
unsafe impl Sync for ExtractRequestV1 {}

#[repr(C)]
pub struct ReplaceRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub bundle_token: u64,
    pub target_archive: *const u8,
    pub target_archive_len: u64,
    pub sdk_replace: SdkReplaceFn,
    pub sdk_ctx: *mut c_void,
}

// SAFETY: plain C ABI POD; input pointer is copied/borrowed only for the synchronous call.
unsafe impl Send for ReplaceRequestV1 {}
unsafe impl Sync for ReplaceRequestV1 {}

const SDK_OPS_SIZE: u32 = std::mem::size_of::<SdkOpsV1>() as u32;
const EXTRACT_REQ_SIZE: u32 = std::mem::size_of::<ExtractRequestV1>() as u32;
const REPLACE_REQ_SIZE: u32 = std::mem::size_of::<ReplaceRequestV1>() as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentKind {
    Material,
    Environment,
    Texture,
}

impl ContentKind {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Material => NRB_CONTENT_MATERIAL,
            Self::Environment => NRB_CONTENT_ENVIRONMENT,
            Self::Texture => NRB_CONTENT_TEXTURE,
        }
    }

    pub fn from_u32(value: u32) -> Result<Self, i32> {
        match value {
            NRB_CONTENT_MATERIAL => Ok(Self::Material),
            NRB_CONTENT_ENVIRONMENT => Ok(Self::Environment),
            NRB_CONTENT_TEXTURE => Ok(Self::Texture),
            _ => Err(NRB_INVALID),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderChildNode {
    pub id: [u8; 16],
    pub parent_node_index: u32,
    pub depth: u32,
    pub name_is_set: bool,
    pub name: String,
    pub has_userdata: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderContentEntry {
    pub kind: ContentKind,
    pub component_index: i32,
    pub id: [u8; 16],
    pub name_is_set: bool,
    pub name: String,
    pub xml: String,
    pub has_userdata: bool,
    pub children: Vec<RenderChildNode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderBundleManifest {
    pub token: u64,
    pub contents: Vec<RenderContentEntry>,
    pub rdk_document_xml: String,
    pub produced_archive: Option<Vec<u8>>,
    pub produced_archive_sha256: Option<[u8; 32]>,
}

/// Safe RAII handle owning an extracted or replaced render bundle lease.
/// Releases the token automatically on drop if not explicitly released.
pub struct RenderBundleHandle {
    token: u64,
}

impl RenderBundleHandle {
    /// Extract a render bundle from a validated manifest (pure Rust / direct route).
    pub fn from_manifest(manifest: &RenderBundleManifest) -> Result<Self, i32> {
        let raw = encode_manifest(manifest)?;
        let req = ExtractRequestV1 {
            abi_version: ABI_VERSION,
            record_size: EXTRACT_REQ_SIZE,
            flags: NRB_EXTRACT_DIRECT_MANIFEST,
            reserved: 0,
            input_bytes: raw.as_ptr(),
            input_len: raw.len() as u64,
            sdk_extract: None,
            sdk_ctx: std::ptr::null_mut(),
        };
        let mut token = 0u64;
        // SAFETY: `req` and `token` are live, aligned, non-overlapping locals.
        let status = unsafe { narwhal_render_bundle_extract_v1(&req, &mut token) };
        if status == NRB_OK {
            Ok(Self { token })
        } else {
            Err(status)
        }
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn read_bytes(&self) -> Result<Vec<u8>, i32> {
        // SAFETY: null/0 capacity queries the required byte length without touching output.
        let needed = unsafe { narwhal_render_bundle_read_v1(self.token, std::ptr::null_mut(), 0) };
        if needed < 0 {
            return Err((-needed) as i32);
        }
        let len = usize::try_from(needed).map_err(|_| NRB_LIMIT)?;
        let mut buf = vec![0u8; len];
        // SAFETY: `buf` is uniquely owned and writable for `len` bytes.
        let got = unsafe { narwhal_render_bundle_read_v1(self.token, buf.as_mut_ptr(), len) };
        if got < 0 {
            return Err((-got) as i32);
        }
        if got != needed {
            return Err(NRB_CORRUPT);
        }
        Ok(buf)
    }

    pub fn decode(&self) -> Result<RenderBundleManifest, i32> {
        let bytes = self.read_bytes()?;
        decode_manifest(&bytes)
    }

    pub fn release(mut self) -> Result<(), i32> {
        let tok = self.token;
        self.token = 0;
        let status = narwhal_render_bundle_release_v1(tok);
        if status == NRB_OK {
            Ok(())
        } else {
            Err(status)
        }
    }
}

impl Drop for RenderBundleHandle {
    fn drop(&mut self) {
        if self.token != 0 {
            let tok = self.token;
            self.token = 0;
            let _ = narwhal_render_bundle_release_v1(tok);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ServiceState {
    Open,
    Closing,
    Closed,
}

struct RetainedBundle {
    data: Vec<u8>,
    charged: usize,
}

impl RetainedBundle {
    fn from_vec(data: Vec<u8>, guard: ChargeGuard) -> Self {
        let charged = guard.disarm();
        Self { data, charged }
    }

    fn as_slice(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for RetainedBundle {
    fn drop(&mut self) {
        if self.charged != 0 {
            CHARGED_BYTES.fetch_sub(self.charged, Ordering::SeqCst);
        }
    }
}

struct ChargeGuard(usize);

impl ChargeGuard {
    fn empty() -> Self {
        Self(0)
    }

    fn disarm(mut self) -> usize {
        let n = self.0;
        self.0 = 0;
        n
    }

    fn merge(mut self, mut other: Self) -> Self {
        let total = self.0.saturating_add(other.0);
        self.0 = 0;
        other.0 = 0;
        Self(total)
    }
}

impl Drop for ChargeGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            CHARGED_BYTES.fetch_sub(self.0, Ordering::SeqCst);
        }
    }
}

static CHARGED_BYTES: AtomicUsize = AtomicUsize::new(0);

fn try_charge_bytes(amount: usize) -> Result<ChargeGuard, i32> {
    if amount == 0 {
        return Ok(ChargeGuard::empty());
    }
    let mut cur = CHARGED_BYTES.load(Ordering::SeqCst);
    loop {
        let next = cur
            .checked_add(amount)
            .filter(|&n| n <= NRB_MAX_TOTAL_BUNDLE_BYTES)
            .ok_or(NRB_LIMIT)?;
        match CHARGED_BYTES.compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(ChargeGuard(amount)),
            Err(observed) => cur = observed,
        }
    }
}

struct SlotEntry {
    last_generation: u32,
    bytes: Option<Arc<RetainedBundle>>,
}

struct RegisteredSdk {
    extract: SdkExtractFn,
    replace: SdkReplaceFn,
    sdk_ctx: usize,
}

struct BundleStore {
    state: ServiceState,
    next_generation: u32,
    next_op_id: u64,
    slots: Vec<SlotEntry>,
    active_bundles: usize,
    active_reads: usize,
    in_flight: HashMap<u64, bool>,
    sdk: Option<RegisteredSdk>,
}

static STORE: OnceLock<Mutex<BundleStore>> = OnceLock::new();

fn lock_store() -> Result<std::sync::MutexGuard<'static, BundleStore>, i32> {
    STORE
        .get_or_init(|| {
            Mutex::new(BundleStore {
                state: ServiceState::Open,
                next_generation: 1,
                next_op_id: 1,
                slots: Vec::new(),
                active_bundles: 0,
                active_reads: 0,
                in_flight: HashMap::new(),
                sdk: None,
            })
        })
        .lock()
        .map_err(|_| NRB_POISONED)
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

fn read_u32(bytes: &[u8], at: usize) -> Result<u32, i32> {
    let end = at.checked_add(4).ok_or(NRB_INVALID)?;
    let slice = bytes.get(at..end).ok_or(NRB_INVALID)?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| NRB_INVALID)?;
    Ok(u32::from_le_bytes(arr))
}

fn read_i32(bytes: &[u8], at: usize) -> Result<i32, i32> {
    let end = at.checked_add(4).ok_or(NRB_INVALID)?;
    let slice = bytes.get(at..end).ok_or(NRB_INVALID)?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| NRB_INVALID)?;
    Ok(i32::from_le_bytes(arr))
}

fn read_u64(bytes: &[u8], at: usize) -> Result<u64, i32> {
    let end = at.checked_add(8).ok_or(NRB_INVALID)?;
    let slice = bytes.get(at..end).ok_or(NRB_INVALID)?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| NRB_INVALID)?;
    Ok(u64::from_le_bytes(arr))
}

fn read_bytes16(bytes: &[u8], at: usize) -> Result<[u8; 16], i32> {
    let end = at.checked_add(16).ok_or(NRB_INVALID)?;
    let slice = bytes.get(at..end).ok_or(NRB_INVALID)?;
    slice.try_into().map_err(|_| NRB_INVALID)
}

fn read_bytes32(bytes: &[u8], at: usize) -> Result<[u8; 32], i32> {
    let end = at.checked_add(32).ok_or(NRB_INVALID)?;
    let slice = bytes.get(at..end).ok_or(NRB_INVALID)?;
    slice.try_into().map_err(|_| NRB_INVALID)
}

fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

fn span_is_valid<T>(ptr: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if ptr.is_null() || !is_aligned(ptr) {
        return false;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a_len != 0 && b_len != 0 && a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn check_clean_text(slice: &[u8]) -> Result<&str, i32> {
    if slice.contains(&0) {
        return Err(NRB_INVALID);
    }
    std::str::from_utf8(slice).map_err(|_| NRB_INVALID)
}

fn find_subslice(haystack: &[u8], start: usize, needle: &[u8]) -> Option<usize> {
    haystack
        .get(start..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|pos| start + pos)
}

fn is_content_tag(name: &[u8]) -> bool {
    matches!(name, b"material" | b"environment" | b"texture")
}

/// Pre-check XML element and render-content nesting depths before invoking recursive SDK parsers.
fn validate_xml_nesting_depth(
    xml: &str,
    max_content_depth: u32,
    max_total_depth: usize,
) -> Result<(), i32> {
    let b = xml.as_bytes();
    let mut i = 0usize;
    let mut total_depth = 0usize;
    let mut content_depth = 0u32;

    while let Some(&ch) = b.get(i) {
        if ch != b'<' {
            i += 1;
            continue;
        }
        if b.get(i..i + 2) == Some(b"<?") {
            match find_subslice(b, i + 2, b"?>") {
                Some(end) => {
                    i = end + 2;
                    continue;
                }
                None => break,
            }
        }
        if b.get(i..i + 4) == Some(b"<!--") {
            match find_subslice(b, i + 4, b"-->") {
                Some(end) => {
                    i = end + 3;
                    continue;
                }
                None => break,
            }
        }
        if b.get(i..i + 9) == Some(b"<![CDATA[") {
            match find_subslice(b, i + 9, b"]]>") {
                Some(end) => {
                    i = end + 3;
                    continue;
                }
                None => break,
            }
        }
        if b.get(i + 1) == Some(&b'!') {
            match b
                .get(i + 2..)
                .and_then(|s| s.iter().position(|&c| c == b'>'))
            {
                Some(rel) => {
                    i = i + 2 + rel + 1;
                    continue;
                }
                None => break,
            }
        }

        let is_close = b.get(i + 1) == Some(&b'/');
        let name_start = if is_close { i + 2 } else { i + 1 };
        let mut p = name_start;
        while let Some(&c) = b.get(p) {
            if c.is_ascii_whitespace() || c == b'>' || c == b'/' {
                break;
            }
            p += 1;
        }
        let tag_name = &b[name_start..p];

        let mut quote: Option<u8> = None;
        let mut last_non_ws = 0u8;
        let mut close_idx = None;
        while let Some(&c) = b.get(p) {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == b'"' || c == b'\'' {
                quote = Some(c);
                last_non_ws = c;
            } else if c == b'>' {
                close_idx = Some(p);
                break;
            } else if !c.is_ascii_whitespace() {
                last_non_ws = c;
            }
            p += 1;
        }
        let Some(end) = close_idx else {
            break;
        };

        if is_close {
            total_depth = total_depth.saturating_sub(1);
            if is_content_tag(tag_name) {
                content_depth = content_depth.saturating_sub(1);
            }
        } else if !tag_name.is_empty() {
            total_depth += 1;
            if total_depth > max_total_depth {
                return Err(NRB_LIMIT);
            }
            if is_content_tag(tag_name) {
                content_depth += 1;
                if content_depth > max_content_depth {
                    return Err(NRB_LIMIT);
                }
            }
            if last_non_ws == b'/' {
                total_depth -= 1;
                if is_content_tag(tag_name) {
                    content_depth -= 1;
                }
            }
        }
        i = end + 1;
    }
    Ok(())
}

/// Encode a `RenderBundleManifest` into the canonical v1 record stream.
pub fn encode_manifest(manifest: &RenderBundleManifest) -> Result<Vec<u8>, i32> {
    if manifest.contents.len() > NRB_MAX_CONTENTS {
        return Err(NRB_LIMIT);
    }
    if manifest.rdk_document_xml.len() > NRB_MAX_XML_BYTES {
        return Err(NRB_LIMIT);
    }
    if manifest.rdk_document_xml.as_bytes().contains(&0) {
        return Err(NRB_INVALID);
    }
    validate_xml_nesting_depth(
        &manifest.rdk_document_xml,
        NRB_MAX_TREE_DEPTH + 1,
        NRB_MAX_XML_NESTING,
    )?;
    let mut total_children: u64 = 0;
    let mut total_bytes: usize = HEADER_SIZE;
    let mut seen_top_ids: HashSet<[u8; 16]> = HashSet::new();

    for content in &manifest.contents {
        if content.has_userdata {
            return Err(NRB_USERDATA);
        }
        if content.id == [0u8; 16] || !seen_top_ids.insert(content.id) {
            return Err(NRB_INVALID);
        }
        if content.component_index < -1 {
            return Err(NRB_INVALID);
        }
        if !content.name_is_set && !content.name.is_empty() {
            return Err(NRB_INVALID);
        }
        if content.name.len() > NRB_MAX_NAME_BYTES || content.xml.len() > NRB_MAX_XML_BYTES {
            return Err(NRB_LIMIT);
        }
        if content.name.as_bytes().contains(&0) || content.xml.as_bytes().contains(&0) {
            return Err(NRB_INVALID);
        }
        validate_xml_nesting_depth(&content.xml, NRB_MAX_TREE_DEPTH + 1, NRB_MAX_XML_NESTING)?;
        if content.children.len() > NRB_MAX_CHILDREN_PER_CONTENT {
            return Err(NRB_LIMIT);
        }
        let rec_size = CONTENT_PREFIX_SIZE
            .checked_add(content.name.len())
            .and_then(|n| n.checked_add(content.xml.len()))
            .ok_or(NRB_LIMIT)?;
        if u32::try_from(rec_size).is_err() {
            return Err(NRB_LIMIT);
        }
        total_bytes = total_bytes.checked_add(rec_size).ok_or(NRB_LIMIT)?;
        total_children = total_children
            .checked_add(content.children.len() as u64)
            .ok_or(NRB_LIMIT)?;

        let mut seen_tree_ids: HashSet<[u8; 16]> = HashSet::new();
        seen_tree_ids.insert(content.id);
        let mut depths: Vec<u32> = Vec::with_capacity(content.children.len());
        let mut stack: Vec<u32> = Vec::new();
        for (idx, child) in content.children.iter().enumerate() {
            if child.has_userdata {
                return Err(NRB_USERDATA);
            }
            if child.id == [0u8; 16] || !seen_tree_ids.insert(child.id) {
                return Err(NRB_INVALID);
            }
            if !child.name_is_set && !child.name.is_empty() {
                return Err(NRB_INVALID);
            }
            if child.name.len() > NRB_MAX_NAME_BYTES {
                return Err(NRB_LIMIT);
            }
            if child.name.as_bytes().contains(&0) {
                return Err(NRB_INVALID);
            }
            if child.depth == 0 {
                return Err(NRB_INVALID);
            }
            if child.depth > NRB_MAX_TREE_DEPTH {
                return Err(NRB_LIMIT);
            }
            if child.parent_node_index == u32::MAX {
                if child.depth != 1 {
                    return Err(NRB_INVALID);
                }
                stack.clear();
                stack.push(idx as u32);
            } else {
                let p_usize = usize::try_from(child.parent_node_index).map_err(|_| NRB_INVALID)?;
                let parent_depth = *depths.get(p_usize).ok_or(NRB_INVALID)?;
                let expected_depth = parent_depth.checked_add(1).ok_or(NRB_LIMIT)?;
                if child.depth != expected_depth {
                    return Err(NRB_INVALID);
                }
                while let Some(&top) = stack.last() {
                    if top == child.parent_node_index {
                        break;
                    }
                    stack.pop();
                }
                if stack.is_empty() {
                    return Err(NRB_INVALID);
                }
                stack.push(idx as u32);
            }
            depths.push(child.depth);
            let child_size = CHILD_PREFIX_SIZE
                .checked_add(child.name.len())
                .ok_or(NRB_LIMIT)?;
            if u32::try_from(child_size).is_err() {
                return Err(NRB_LIMIT);
            }
            total_bytes = total_bytes.checked_add(child_size).ok_or(NRB_LIMIT)?;
        }
    }

    let rdk_rec_size = RDK_XML_PREFIX_SIZE
        .checked_add(manifest.rdk_document_xml.len())
        .ok_or(NRB_LIMIT)?;
    if u32::try_from(rdk_rec_size).is_err() {
        return Err(NRB_LIMIT);
    }
    total_bytes = total_bytes.checked_add(rdk_rec_size).ok_or(NRB_LIMIT)?;

    let mut header_flags = 0u32;
    if let Some(archive) = &manifest.produced_archive {
        if archive.is_empty() {
            return Err(NRB_CORRUPT);
        }
        if archive.len() > NRB_MAX_ARCHIVE_BYTES {
            return Err(NRB_LIMIT);
        }
        let arch_rec_size = ARCHIVE_PREFIX_SIZE
            .checked_add(archive.len())
            .ok_or(NRB_LIMIT)?;
        if u32::try_from(arch_rec_size).is_err() {
            return Err(NRB_LIMIT);
        }
        total_bytes = total_bytes.checked_add(arch_rec_size).ok_or(NRB_LIMIT)?;
        header_flags |= NRB_HEADER_HAS_ARCHIVE;
    }

    if total_bytes > NRB_MAX_BUNDLE_BYTES {
        return Err(NRB_LIMIT);
    }

    let mut out = Vec::with_capacity(total_bytes);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, HEADER_SIZE as u32);
    put_u32(&mut out, NRB_RECORD_BUNDLE_HEADER);
    put_u32(&mut out, header_flags);
    put_u64(&mut out, manifest.token);
    put_u64(&mut out, manifest.contents.len() as u64);
    put_u64(&mut out, total_children);
    put_u64(&mut out, manifest.rdk_document_xml.len() as u64);

    for content in &manifest.contents {
        let rec_size = (CONTENT_PREFIX_SIZE + content.name.len() + content.xml.len()) as u32;
        let flags = u32::from(content.name_is_set) * NRB_FLAG_NAME_IS_SET;
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, rec_size);
        put_u32(&mut out, NRB_RECORD_CONTENT);
        put_u32(&mut out, content.kind.as_u32());
        put_i32(&mut out, content.component_index);
        put_u32(&mut out, flags);
        out.extend_from_slice(&content.id);
        put_u32(&mut out, content.children.len() as u32);
        put_u32(&mut out, content.name.len() as u32);
        put_u64(&mut out, content.xml.len() as u64);
        out.extend_from_slice(content.name.as_bytes());
        out.extend_from_slice(content.xml.as_bytes());

        for child in &content.children {
            let child_size = (CHILD_PREFIX_SIZE + child.name.len()) as u32;
            let cflags = u32::from(child.name_is_set) * NRB_FLAG_NAME_IS_SET;
            put_u32(&mut out, ABI_VERSION);
            put_u32(&mut out, child_size);
            put_u32(&mut out, NRB_RECORD_CHILD_NODE);
            put_u32(&mut out, cflags);
            out.extend_from_slice(&child.id);
            put_u32(&mut out, child.parent_node_index);
            put_u32(&mut out, child.depth);
            put_u64(&mut out, child.name.len() as u64);
            out.extend_from_slice(child.name.as_bytes());
        }
    }

    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, rdk_rec_size as u32);
    put_u32(&mut out, NRB_RECORD_RDK_XML);
    put_u32(&mut out, 0);
    put_u64(&mut out, manifest.rdk_document_xml.len() as u64);
    out.extend_from_slice(manifest.rdk_document_xml.as_bytes());

    if let Some(archive) = &manifest.produced_archive {
        let computed = sha256_bytes(archive);
        if let Some(supplied) = manifest.produced_archive_sha256 {
            if supplied != computed {
                return Err(NRB_CORRUPT);
            }
        }
        let digest = computed;
        let arch_rec_size = (ARCHIVE_PREFIX_SIZE + archive.len()) as u32;
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, arch_rec_size);
        put_u32(&mut out, NRB_RECORD_ARCHIVE);
        put_u32(&mut out, 0);
        put_u64(&mut out, archive.len() as u64);
        out.extend_from_slice(&digest);
        out.extend_from_slice(archive);
    }

    Ok(out)
}

/// Strictly validate and decode a serialized v1 render bundle stream.
pub fn decode_manifest(bytes: &[u8]) -> Result<RenderBundleManifest, i32> {
    if bytes.len() > NRB_MAX_BUNDLE_BYTES {
        return Err(NRB_LIMIT);
    }
    if bytes.len() < HEADER_SIZE {
        return Err(NRB_INVALID);
    }
    let abi = read_u32(bytes, 0)?;
    let rec_size = read_u32(bytes, 4)?;
    let kind = read_u32(bytes, 8)?;
    let header_flags = read_u32(bytes, 12)?;
    if abi != ABI_VERSION || rec_size != HEADER_SIZE as u32 || kind != NRB_RECORD_BUNDLE_HEADER {
        return Err(NRB_INVALID);
    }
    if (header_flags & !NRB_HEADER_HAS_ARCHIVE) != 0 {
        return Err(NRB_INVALID);
    }
    let token = read_u64(bytes, 16)?;
    let content_count_u64 = read_u64(bytes, 24)?;
    let expected_total_children = read_u64(bytes, 32)?;
    let expected_rdk_len = read_u64(bytes, 40)?;
    if content_count_u64 > NRB_MAX_CONTENTS as u64 {
        return Err(NRB_LIMIT);
    }
    if expected_rdk_len > NRB_MAX_XML_BYTES as u64 {
        return Err(NRB_LIMIT);
    }
    let content_count = usize::try_from(content_count_u64).map_err(|_| NRB_LIMIT)?;
    let mut at = HEADER_SIZE;
    let mut contents = Vec::with_capacity(content_count.min(256));
    let mut seen_top_ids: HashSet<[u8; 16]> = HashSet::new();
    let mut observed_children: u64 = 0;

    for _ in 0..content_count {
        let c_abi = read_u32(bytes, at)?;
        let c_size = read_u32(bytes, at + 4)?;
        let c_kind = read_u32(bytes, at + 8)?;
        if c_abi != ABI_VERSION || c_kind != NRB_RECORD_CONTENT {
            return Err(NRB_INVALID);
        }
        let content_kind = ContentKind::from_u32(read_u32(bytes, at + 12)?)?;
        let component_index = read_i32(bytes, at + 16)?;
        if component_index < -1 {
            return Err(NRB_INVALID);
        }
        let c_flags = read_u32(bytes, at + 20)?;
        if (c_flags & NRB_FLAG_HAS_USERDATA) != 0 {
            return Err(NRB_USERDATA);
        }
        if (c_flags & !(NRB_FLAG_NAME_IS_SET | NRB_FLAG_HAS_USERDATA)) != 0 {
            return Err(NRB_INVALID);
        }
        let name_is_set = (c_flags & NRB_FLAG_NAME_IS_SET) != 0;
        let id = read_bytes16(bytes, at + 24)?;
        if id == [0u8; 16] || !seen_top_ids.insert(id) {
            return Err(NRB_INVALID);
        }
        let child_count = read_u32(bytes, at + 40)?;
        let name_len = read_u32(bytes, at + 44)?;
        let xml_len_u64 = read_u64(bytes, at + 48)?;
        if child_count as usize > NRB_MAX_CHILDREN_PER_CONTENT
            || name_len as usize > NRB_MAX_NAME_BYTES
            || xml_len_u64 > NRB_MAX_XML_BYTES as u64
        {
            return Err(NRB_LIMIT);
        }
        if !name_is_set && name_len != 0 {
            return Err(NRB_INVALID);
        }
        let xml_len = usize::try_from(xml_len_u64).map_err(|_| NRB_LIMIT)?;
        let expected_c_size = CONTENT_PREFIX_SIZE
            .checked_add(name_len as usize)
            .and_then(|n| n.checked_add(xml_len))
            .ok_or(NRB_LIMIT)?;
        if usize::try_from(c_size).ok() != Some(expected_c_size) {
            return Err(NRB_INVALID);
        }
        let name_start = at.checked_add(CONTENT_PREFIX_SIZE).ok_or(NRB_LIMIT)?;
        let name_end = name_start.checked_add(name_len as usize).ok_or(NRB_LIMIT)?;
        let xml_end = name_end.checked_add(xml_len).ok_or(NRB_LIMIT)?;
        let name_slice = bytes.get(name_start..name_end).ok_or(NRB_INVALID)?;
        let xml_slice = bytes.get(name_end..xml_end).ok_or(NRB_INVALID)?;
        let name = check_clean_text(name_slice)?.to_owned();
        let xml = check_clean_text(xml_slice)?.to_owned();
        validate_xml_nesting_depth(&xml, NRB_MAX_TREE_DEPTH + 1, NRB_MAX_XML_NESTING)?;
        at = xml_end;

        let mut seen_tree_ids: HashSet<[u8; 16]> = HashSet::new();
        seen_tree_ids.insert(id);
        let mut children = Vec::with_capacity((child_count as usize).min(64));
        let mut depths: Vec<u32> = Vec::with_capacity((child_count as usize).min(64));
        let mut stack: Vec<u32> = Vec::new();

        for idx in 0..child_count {
            let n_abi = read_u32(bytes, at)?;
            let n_size = read_u32(bytes, at + 4)?;
            let n_kind = read_u32(bytes, at + 8)?;
            if n_abi != ABI_VERSION || n_kind != NRB_RECORD_CHILD_NODE {
                return Err(NRB_INVALID);
            }
            let n_flags = read_u32(bytes, at + 12)?;
            if (n_flags & NRB_FLAG_HAS_USERDATA) != 0 {
                return Err(NRB_USERDATA);
            }
            if (n_flags & !(NRB_FLAG_NAME_IS_SET | NRB_FLAG_HAS_USERDATA)) != 0 {
                return Err(NRB_INVALID);
            }
            let child_name_is_set = (n_flags & NRB_FLAG_NAME_IS_SET) != 0;
            let child_id = read_bytes16(bytes, at + 16)?;
            if child_id == [0u8; 16] || !seen_tree_ids.insert(child_id) {
                return Err(NRB_INVALID);
            }
            let parent_node_index = read_u32(bytes, at + 32)?;
            let depth = read_u32(bytes, at + 36)?;
            let child_name_len_u64 = read_u64(bytes, at + 40)?;
            if child_name_len_u64 > NRB_MAX_NAME_BYTES as u64 {
                return Err(NRB_LIMIT);
            }
            if !child_name_is_set && child_name_len_u64 != 0 {
                return Err(NRB_INVALID);
            }
            if depth == 0 {
                return Err(NRB_INVALID);
            }
            if depth > NRB_MAX_TREE_DEPTH {
                return Err(NRB_LIMIT);
            }
            if parent_node_index == u32::MAX {
                if depth != 1 {
                    return Err(NRB_INVALID);
                }
                stack.clear();
                stack.push(idx);
            } else {
                let p_usize = usize::try_from(parent_node_index).map_err(|_| NRB_INVALID)?;
                let parent_depth = *depths.get(p_usize).ok_or(NRB_INVALID)?;
                let expected_depth = parent_depth.checked_add(1).ok_or(NRB_LIMIT)?;
                if depth != expected_depth {
                    return Err(NRB_INVALID);
                }
                while let Some(&top) = stack.last() {
                    if top == parent_node_index {
                        break;
                    }
                    stack.pop();
                }
                if stack.is_empty() {
                    return Err(NRB_INVALID);
                }
                stack.push(idx);
            }
            depths.push(depth);

            let child_name_len = usize::try_from(child_name_len_u64).map_err(|_| NRB_LIMIT)?;
            let expected_n_size = CHILD_PREFIX_SIZE
                .checked_add(child_name_len)
                .ok_or(NRB_LIMIT)?;
            if usize::try_from(n_size).ok() != Some(expected_n_size) {
                return Err(NRB_INVALID);
            }
            let cname_start = at.checked_add(CHILD_PREFIX_SIZE).ok_or(NRB_LIMIT)?;
            let cname_end = cname_start.checked_add(child_name_len).ok_or(NRB_LIMIT)?;
            let cname_slice = bytes.get(cname_start..cname_end).ok_or(NRB_INVALID)?;
            let cname = check_clean_text(cname_slice)?.to_owned();
            at = cname_end;

            children.push(RenderChildNode {
                id: child_id,
                parent_node_index,
                depth,
                name_is_set: child_name_is_set,
                name: cname,
                has_userdata: false,
            });
            observed_children = observed_children.checked_add(1).ok_or(NRB_LIMIT)?;
        }

        contents.push(RenderContentEntry {
            kind: content_kind,
            component_index,
            id,
            name_is_set,
            name,
            xml,
            has_userdata: false,
            children,
        });
    }

    if observed_children != expected_total_children {
        return Err(NRB_INVALID);
    }

    let r_abi = read_u32(bytes, at)?;
    let r_size = read_u32(bytes, at + 4)?;
    let r_kind = read_u32(bytes, at + 8)?;
    let r_reserved = read_u32(bytes, at + 12)?;
    let r_len_u64 = read_u64(bytes, at + 16)?;
    if r_abi != ABI_VERSION
        || r_kind != NRB_RECORD_RDK_XML
        || r_reserved != 0
        || r_len_u64 != expected_rdk_len
    {
        return Err(NRB_INVALID);
    }
    let r_len = usize::try_from(r_len_u64).map_err(|_| NRB_LIMIT)?;
    let expected_r_size = RDK_XML_PREFIX_SIZE.checked_add(r_len).ok_or(NRB_LIMIT)?;
    if usize::try_from(r_size).ok() != Some(expected_r_size) {
        return Err(NRB_INVALID);
    }
    let r_start = at.checked_add(RDK_XML_PREFIX_SIZE).ok_or(NRB_LIMIT)?;
    let r_end = r_start.checked_add(r_len).ok_or(NRB_LIMIT)?;
    let r_slice = bytes.get(r_start..r_end).ok_or(NRB_INVALID)?;
    let rdk_document_xml = check_clean_text(r_slice)?.to_owned();
    validate_xml_nesting_depth(
        &rdk_document_xml,
        NRB_MAX_TREE_DEPTH + 1,
        NRB_MAX_XML_NESTING,
    )?;
    at = r_end;

    let mut produced_archive = None;
    let mut produced_archive_sha256 = None;
    if (header_flags & NRB_HEADER_HAS_ARCHIVE) != 0 {
        let a_abi = read_u32(bytes, at)?;
        let a_size = read_u32(bytes, at + 4)?;
        let a_kind = read_u32(bytes, at + 8)?;
        let a_reserved = read_u32(bytes, at + 12)?;
        let a_len_u64 = read_u64(bytes, at + 16)?;
        if a_abi != ABI_VERSION || a_kind != NRB_RECORD_ARCHIVE || a_reserved != 0 {
            return Err(NRB_INVALID);
        }
        if a_len_u64 == 0 {
            return Err(NRB_CORRUPT);
        }
        if a_len_u64 > NRB_MAX_ARCHIVE_BYTES as u64 {
            return Err(NRB_LIMIT);
        }
        let a_len = usize::try_from(a_len_u64).map_err(|_| NRB_LIMIT)?;
        let expected_a_size = ARCHIVE_PREFIX_SIZE.checked_add(a_len).ok_or(NRB_LIMIT)?;
        if usize::try_from(a_size).ok() != Some(expected_a_size) {
            return Err(NRB_INVALID);
        }
        let digest = read_bytes32(bytes, at + 24)?;
        let a_start = at.checked_add(ARCHIVE_PREFIX_SIZE).ok_or(NRB_LIMIT)?;
        let a_end = a_start.checked_add(a_len).ok_or(NRB_LIMIT)?;
        let a_slice = bytes.get(a_start..a_end).ok_or(NRB_INVALID)?;
        if sha256_bytes(a_slice) != digest {
            return Err(NRB_CORRUPT);
        }
        produced_archive = Some(a_slice.to_vec());
        produced_archive_sha256 = Some(digest);
        at = a_end;
    }

    if at != bytes.len() {
        return Err(NRB_INVALID);
    }

    Ok(RenderBundleManifest {
        token,
        contents,
        rdk_document_xml,
        produced_archive,
        produced_archive_sha256,
    })
}

fn validate_raw_extract_manifest_slice(bytes: &[u8]) -> Result<(), i32> {
    let manifest = decode_manifest(bytes)?;
    if manifest.produced_archive.is_some() {
        return Err(NRB_INVALID);
    }
    Ok(())
}

fn patch_header_token(bytes: &mut [u8], token: u64) -> Result<(), i32> {
    let dst = bytes.get_mut(16..24).ok_or(NRB_INVALID)?;
    dst.copy_from_slice(&token.to_le_bytes());
    Ok(())
}

fn make_token(generation: u32, slot_index_zero_based: usize) -> Result<u64, i32> {
    let slot_one_based = u32::try_from(slot_index_zero_based)
        .ok()
        .and_then(|s| s.checked_add(1))
        .ok_or(NRB_LIMIT)?;
    if generation == 0 || slot_one_based == 0 {
        return Err(NRB_LIMIT);
    }
    Ok((u64::from(generation) << 32) | u64::from(slot_one_based))
}

fn lookup_slot(store: &BundleStore, token: u64) -> Result<usize, i32> {
    if token == 0 {
        return Err(NRB_ABSENT);
    }
    let gen = (token >> 32) as u32;
    let slot_one = (token & 0xFFFF_FFFF) as u32;
    if gen == 0 || slot_one == 0 {
        return Err(NRB_ABSENT);
    }
    let idx = (slot_one - 1) as usize;
    let Some(slot) = store.slots.get(idx) else {
        return Err(NRB_ABSENT);
    };
    if slot.bytes.is_some() && slot.last_generation == gen {
        return Ok(idx);
    }
    if gen <= slot.last_generation {
        return Err(NRB_STALE);
    }
    Err(NRB_ABSENT)
}

fn store_bundle(
    store: &mut BundleStore,
    mut bytes: Vec<u8>,
    charge: ChargeGuard,
) -> Result<u64, i32> {
    if store.state != ServiceState::Open {
        return Err(NRB_CLOSED);
    }
    if store.active_bundles >= NRB_MAX_BUNDLES {
        return Err(NRB_LIMIT);
    }
    let generation = store.next_generation;
    let next_gen = generation.checked_add(1).ok_or(NRB_LIMIT)?;

    let slot_idx = if let Some(idx) = store.slots.iter().position(|s| s.bytes.is_none()) {
        idx
    } else if store.slots.len() < NRB_MAX_BUNDLES {
        store.slots.push(SlotEntry {
            last_generation: 0,
            bytes: None,
        });
        store.slots.len() - 1
    } else {
        return Err(NRB_LIMIT);
    };

    let token = make_token(generation, slot_idx)?;
    patch_header_token(&mut bytes, token)?;

    let slot = store.slots.get_mut(slot_idx).ok_or(NRB_LIMIT)?;
    slot.last_generation = generation;
    slot.bytes = Some(Arc::new(RetainedBundle::from_vec(bytes, charge)));
    store.next_generation = next_gen;
    store.active_bundles = store.active_bundles.checked_add(1).ok_or(NRB_LIMIT)?;
    Ok(token)
}

struct EmitCollector {
    max_bytes: usize,
    emitted: bool,
    status: i32,
    data: Vec<u8>,
    charge: ChargeGuard,
}

/// # Safety
/// `ctx` must point to our stack-local `EmitCollector` for the duration of the
/// synchronous `sdk_extract`/`sdk_replace` call; callbacks must invoke `emit`
/// synchronously and never concurrently or after returning.
unsafe extern "C" fn emit_trampoline(ctx: *mut c_void, bytes: *const u8, len: usize) -> i32 {
    if ctx.is_null() {
        return NRB_INVALID;
    }
    // SAFETY: `ctx` points to our local `EmitCollector` for the duration of the synchronous callback.
    let collector = unsafe { &mut *(ctx as *mut EmitCollector) };
    if collector.emitted {
        collector.status = NRB_INVALID;
        return NRB_INVALID;
    }
    if len > collector.max_bytes {
        collector.status = NRB_LIMIT;
        return NRB_LIMIT;
    }
    if !span_is_valid(bytes, len) {
        collector.status = NRB_INVALID;
        return NRB_INVALID;
    }
    let guard = match try_charge_bytes(len) {
        Ok(g) => g,
        Err(status) => {
            collector.status = status;
            return status;
        }
    };
    collector.emitted = true;
    collector.charge = guard;
    if len > 0 {
        // SAFETY: `span_is_valid` checked non-null, readable length `len`.
        let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
        collector.data.extend_from_slice(slice);
    }
    NRB_OK
}

struct InFlightGuard {
    op_id: u64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut store) = lock_store() {
            store.in_flight.remove(&self.op_id);
        }
    }
}

fn check_admission(store: &BundleStore) -> Result<(), i32> {
    if store.state != ServiceState::Open {
        return Err(NRB_CLOSED);
    }
    if store.active_bundles >= NRB_MAX_BUNDLES {
        return Err(NRB_LIMIT);
    }
    Ok(())
}

fn begin_in_flight(store: &mut BundleStore) -> Result<InFlightGuard, i32> {
    check_admission(store)?;
    let op_id = store.next_op_id;
    store.next_op_id = op_id.checked_add(1).ok_or(NRB_LIMIT)?;
    store.in_flight.insert(op_id, false);
    Ok(InFlightGuard { op_id })
}

fn finish_in_flight(store: &mut BundleStore, guard: InFlightGuard) -> Result<(), i32> {
    let op_id = guard.op_id;
    std::mem::forget(guard);
    let was_cancelled = store.in_flight.remove(&op_id).unwrap_or(false);
    if was_cancelled {
        return Err(NRB_CANCELLED);
    }
    if store.state != ServiceState::Open {
        return Err(NRB_CLOSED);
    }
    Ok(())
}

fn complete_op(
    guard: InFlightGuard,
    outcome: Result<(Vec<u8>, ChargeGuard), i32>,
) -> Result<u64, i32> {
    let mut store = lock_store()?;
    finish_in_flight(&mut store, guard)?;
    let (bytes, charge) = outcome?;
    store_bundle(&mut store, bytes, charge)
}

fn extract_impl(req: &ExtractRequestV1, input_slice: &[u8]) -> Result<u64, i32> {
    if req.flags == NRB_EXTRACT_DIRECT_MANIFEST {
        if req.sdk_extract.is_some() {
            return Err(NRB_INVALID);
        }
        let guard = {
            let mut store = lock_store()?;
            begin_in_flight(&mut store)?
        };
        let outcome = (|| -> Result<(Vec<u8>, ChargeGuard), i32> {
            let charge = try_charge_bytes(input_slice.len())?;
            let input_copy = input_slice.to_vec();
            validate_raw_extract_manifest_slice(&input_copy)?;
            Ok((input_copy, charge))
        })();
        return complete_op(guard, outcome);
    }

    if req.flags != NRB_EXTRACT_ARCHIVE {
        return Err(NRB_INVALID);
    }
    if input_slice.is_empty() {
        return Err(NRB_CORRUPT);
    }

    let (extract_fn, sdk_ctx, guard) = {
        let mut store = lock_store()?;
        check_admission(&store)?;
        let (fn_ptr, ctx) = if let Some(f) = req.sdk_extract {
            (f, req.sdk_ctx)
        } else if let Some(sdk) = &store.sdk {
            if let Some(f) = sdk.extract {
                (f, sdk.sdk_ctx as *mut c_void)
            } else {
                return Err(NRB_NO_BACKEND);
            }
        } else {
            return Err(NRB_NO_BACKEND);
        };
        let guard = begin_in_flight(&mut store)?;
        (fn_ptr, ctx, guard)
    };

    let outcome = (|| -> Result<(Vec<u8>, ChargeGuard), i32> {
        let input_charge = try_charge_bytes(input_slice.len())?;
        let input_copy = input_slice.to_vec();

        // Host/SDK callback runs WITHOUT any Rust lock held.
        // Keep `guard` active across validation so concurrent `close_v1` sees `NRB_BUSY`
        // and cancellation wins even if the callback reports another error.
        let mut collector = EmitCollector {
            max_bytes: NRB_MAX_BUNDLE_BYTES,
            emitted: false,
            status: NRB_OK,
            data: Vec::new(),
            charge: ChargeGuard::empty(),
        };
        // SAFETY: `input_copy` is owned and live for this call; `collector` is stack-local and live.
        let cb_status = unsafe {
            extract_fn(
                sdk_ctx,
                input_copy.as_ptr(),
                input_copy.len(),
                Some(emit_trampoline),
                (&mut collector as *mut EmitCollector).cast::<c_void>(),
            )
        };
        drop(input_copy);
        drop(input_charge);

        if collector.status != NRB_OK {
            return Err(collector.status);
        }
        if cb_status != NRB_OK {
            return Err(cb_status);
        }
        if !collector.emitted {
            return Err(NRB_CORRUPT);
        }
        validate_raw_extract_manifest_slice(&collector.data)?;
        Ok((collector.data, collector.charge))
    })();

    complete_op(guard, outcome)
}

fn replace_impl(req: &ReplaceRequestV1, target_slice: &[u8]) -> Result<u64, i32> {
    if req.flags != 0 || req.reserved != 0 || target_slice.is_empty() {
        return Err(
            if target_slice.is_empty() && req.flags == 0 && req.reserved == 0 {
                NRB_CORRUPT
            } else {
                NRB_INVALID
            },
        );
    }

    let (bundle_arc, replace_fn, sdk_ctx, guard) = {
        let mut store = lock_store()?;
        check_admission(&store)?;
        let slot_idx = lookup_slot(&store, req.bundle_token)?;
        let bundle_arc = store
            .slots
            .get(slot_idx)
            .and_then(|s| s.bytes.as_ref())
            .map(Arc::clone)
            .ok_or(NRB_ABSENT)?;
        let (fn_ptr, ctx) = if let Some(f) = req.sdk_replace {
            (f, req.sdk_ctx)
        } else if let Some(sdk) = &store.sdk {
            if let Some(f) = sdk.replace {
                (f, sdk.sdk_ctx as *mut c_void)
            } else {
                return Err(NRB_NO_BACKEND);
            }
        } else {
            return Err(NRB_NO_BACKEND);
        };
        let guard = begin_in_flight(&mut store)?;
        (bundle_arc, fn_ptr, ctx, guard)
    };

    let outcome = (|| -> Result<(Vec<u8>, ChargeGuard), i32> {
        let target_charge = try_charge_bytes(target_slice.len())?;
        let target_copy = target_slice.to_vec();

        // Normalize the source bundle to its pure manifest form (stripping any prior
        // `NRB_RECORD_ARCHIVE`) so chaining a replacement result onto another target works.
        let mut source_manifest = decode_manifest(bundle_arc.as_slice())?;
        source_manifest.produced_archive = None;
        source_manifest.produced_archive_sha256 = None;
        source_manifest.token = 0;
        let clean_bundle_bytes = encode_manifest(&source_manifest)?;
        let clean_charge = try_charge_bytes(clean_bundle_bytes.len())?;

        // Host/SDK callback runs WITHOUT any Rust lock held; `clean_bundle_bytes` and
        // `bundle_arc` pin the source bundle, and `guard` stays active until publication.
        let mut collector = EmitCollector {
            max_bytes: NRB_MAX_ARCHIVE_BYTES,
            emitted: false,
            status: NRB_OK,
            data: Vec::new(),
            charge: ChargeGuard::empty(),
        };
        // SAFETY: `clean_bundle_bytes` and `target_copy` are owned/live for this call; `collector` is local.
        let cb_status = unsafe {
            replace_fn(
                sdk_ctx,
                clean_bundle_bytes.as_ptr(),
                clean_bundle_bytes.len(),
                target_copy.as_ptr(),
                target_copy.len(),
                Some(emit_trampoline),
                (&mut collector as *mut EmitCollector).cast::<c_void>(),
            )
        };
        drop(target_copy);
        drop(target_charge);
        drop(bundle_arc);

        if collector.status != NRB_OK {
            return Err(collector.status);
        }
        if cb_status != NRB_OK {
            return Err(cb_status);
        }
        if !collector.emitted || collector.data.is_empty() {
            return Err(NRB_CORRUPT);
        }
        let archive_len = collector.data.len();
        if archive_len > NRB_MAX_ARCHIVE_BYTES {
            return Err(NRB_LIMIT);
        }
        let digest = sha256_bytes(&collector.data);
        let arch_rec_size = ARCHIVE_PREFIX_SIZE
            .checked_add(archive_len)
            .ok_or(NRB_LIMIT)?;
        if u32::try_from(arch_rec_size).is_err() {
            return Err(NRB_LIMIT);
        }

        let mut prefix = clean_bundle_bytes;
        let mut prefix_charge = clean_charge;
        let old_flags = read_u32(&prefix, 12)?;
        prefix[12..16].copy_from_slice(&(old_flags | NRB_HEADER_HAS_ARCHIVE).to_le_bytes());

        let header_extra = try_charge_bytes(ARCHIVE_PREFIX_SIZE)?;
        prefix_charge = prefix_charge.merge(header_extra);
        let total_encoded_len = prefix.len().checked_add(archive_len).ok_or(NRB_LIMIT)?;
        if total_encoded_len > NRB_MAX_BUNDLE_BYTES {
            return Err(NRB_LIMIT);
        }
        put_u32(&mut prefix, ABI_VERSION);
        put_u32(&mut prefix, arch_rec_size as u32);
        put_u32(&mut prefix, NRB_RECORD_ARCHIVE);
        put_u32(&mut prefix, 0);
        put_u64(&mut prefix, archive_len as u64);
        prefix.extend_from_slice(&digest);

        collector.data.splice(0..0, prefix);
        let total_charge = collector.charge.merge(prefix_charge);
        Ok((collector.data, total_charge))
    })();

    complete_op(guard, outcome)
}

#[no_mangle]
pub extern "C" fn narwhal_render_bundle_abi() -> u32 {
    ABI_VERSION
}

/// Register (or clear) process-wide openNURBS SDK callbacks.
/// Returns `NRB_BUSY` while any SDK callback is in flight so callers cannot
/// invalidate an active `sdk_ctx` or callback function pointer.
///
/// # Safety
/// `ops` must address one aligned `SdkOpsV1` with `abi_version == 1` and
/// `record_size == sizeof(SdkOpsV1)`. Two operations may invoke registered callbacks
/// concurrently with the same `sdk_ctx`, so callbacks MUST be thread-safe, synchronize
/// any shared `sdk_ctx` state, catch exceptions/panics locally (never unwind across C ABI),
/// and invoke `emit` synchronously and non-concurrently within each invocation.
#[no_mangle]
pub unsafe extern "C" fn narwhal_render_bundle_register_sdk_v1(ops: *const SdkOpsV1) -> i32 {
    if ops.is_null() || !is_aligned(ops) {
        return NRB_INVALID;
    }
    // SAFETY: non-null, `read_unaligned` validates header before forming a full copy.
    let (abi, size) = unsafe {
        (
            std::ptr::read_unaligned(ops.cast::<u32>()),
            std::ptr::read_unaligned(ops.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || size != SDK_OPS_SIZE {
        return NRB_INVALID;
    }
    // SAFETY: non-null, aligned, and verified size.
    let ops = unsafe { std::ptr::read(ops) };
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        if !store.in_flight.is_empty() {
            return Err(NRB_BUSY);
        }
        if store.state != ServiceState::Open {
            return Err(NRB_CLOSED);
        }
        store.sdk = if ops.extract.is_none() && ops.replace.is_none() {
            None
        } else {
            Some(RegisteredSdk {
                extract: ops.extract,
                replace: ops.replace,
                sdk_ctx: ops.sdk_ctx as usize,
            })
        };
        Ok(())
    })) {
        Ok(Ok(())) => NRB_OK,
        Ok(Err(status)) => status,
        Err(_) => NRB_PANIC,
    }
}

/// Extract a render bundle from a private `.3dm` archive or direct canonical manifest.
/// On `NRB_OK`, writes a nonzero generation-tagged handle to `*token`.
/// On any failure, `*token` is untouched and no bundle is created.
///
/// # Safety
/// `request` addresses one aligned `ExtractRequestV1`; `token` addresses one aligned,
/// writable `u64` outside `request` and `input_bytes[..input_len]`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_render_bundle_extract_v1(
    request: *const ExtractRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() || !is_aligned(request) || !is_aligned(token) {
        return NRB_INVALID;
    }
    let req_addr = request as usize;
    // SAFETY: non-null; `read_unaligned` validates ABI metadata before reading full struct.
    let (abi, size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || size != EXTRACT_REQ_SIZE {
        return NRB_INVALID;
    }
    // SAFETY: non-null, aligned, and verified size.
    let req = unsafe { std::ptr::read(request) };
    if req.reserved != 0 {
        return NRB_INVALID;
    }
    let max_input = match req.flags {
        NRB_EXTRACT_ARCHIVE => NRB_MAX_ARCHIVE_BYTES,
        NRB_EXTRACT_DIRECT_MANIFEST => NRB_MAX_BUNDLE_BYTES,
        _ => return NRB_INVALID,
    };
    if req.input_len > max_input as u64 {
        return NRB_LIMIT;
    }
    let Ok(input_len) = usize::try_from(req.input_len) else {
        return NRB_LIMIT;
    };
    if !span_is_valid(req.input_bytes, input_len) {
        return NRB_INVALID;
    }
    let tok_addr = token as usize;
    let tok_len = std::mem::size_of::<u64>();
    if ranges_overlap(tok_addr, tok_len, req_addr, EXTRACT_REQ_SIZE as usize)
        || ranges_overlap(tok_addr, tok_len, req.input_bytes as usize, input_len)
    {
        return NRB_INVALID;
    }
    let input_slice: &[u8] = if input_len == 0 {
        &[]
    } else {
        // SAFETY: `span_is_valid` verified non-null readable span of `input_len` bytes,
        // and non-overlap with `token` was verified above; borrowed synchronously until return.
        unsafe { std::slice::from_raw_parts(req.input_bytes, input_len) }
    };
    match catch_unwind(AssertUnwindSafe(|| extract_impl(&req, input_slice))) {
        Ok(Ok(value)) => {
            // SAFETY: caller supplied aligned, writable, non-overlapping `token`.
            unsafe { *token = value };
            NRB_OK
        }
        Ok(Err(status)) => status,
        Err(_) => NRB_PANIC,
    }
}

/// Replace render contents and document RDK XML inside a target private `.3dm` archive,
/// preserving non-render source records. On `NRB_OK`, writes a nonzero result token to `*token`.
///
/// # Safety
/// `request` addresses one aligned `ReplaceRequestV1`; `token` addresses one aligned,
/// writable `u64` outside `request` and `target_archive[..target_archive_len]`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_render_bundle_replace_v1(
    request: *const ReplaceRequestV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() || !is_aligned(request) || !is_aligned(token) {
        return NRB_INVALID;
    }
    let req_addr = request as usize;
    // SAFETY: non-null; `read_unaligned` validates ABI metadata before reading full struct.
    let (abi, size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi != ABI_VERSION || size != REPLACE_REQ_SIZE {
        return NRB_INVALID;
    }
    // SAFETY: non-null, aligned, and verified size.
    let req = unsafe { std::ptr::read(request) };
    if req.flags != 0 || req.reserved != 0 {
        return NRB_INVALID;
    }
    if req.target_archive_len > NRB_MAX_ARCHIVE_BYTES as u64 {
        return NRB_LIMIT;
    }
    let Ok(target_len) = usize::try_from(req.target_archive_len) else {
        return NRB_LIMIT;
    };
    if !span_is_valid(req.target_archive, target_len) {
        return NRB_INVALID;
    }
    let tok_addr = token as usize;
    let tok_len = std::mem::size_of::<u64>();
    if ranges_overlap(tok_addr, tok_len, req_addr, REPLACE_REQ_SIZE as usize)
        || ranges_overlap(tok_addr, tok_len, req.target_archive as usize, target_len)
    {
        return NRB_INVALID;
    }
    let target_slice: &[u8] = if target_len == 0 {
        &[]
    } else {
        // SAFETY: `span_is_valid` verified non-null readable span of `target_len` bytes,
        // and non-overlap with `token` was verified above; borrowed synchronously until return.
        unsafe { std::slice::from_raw_parts(req.target_archive, target_len) }
    };
    match catch_unwind(AssertUnwindSafe(|| replace_impl(&req, target_slice))) {
        Ok(Ok(value)) => {
            // SAFETY: caller supplied aligned, writable, non-overlapping `token`.
            unsafe { *token = value };
            NRB_OK
        }
        Ok(Err(status)) => status,
        Err(_) => NRB_PANIC,
    }
}

struct ReadGuard;

impl Drop for ReadGuard {
    fn drop(&mut self) {
        if let Ok(mut store) = lock_store() {
            store.active_reads = store.active_reads.saturating_sub(1);
        }
    }
}

/// Read the immutable serialized bundle/result bytes for `token`.
/// Returns required byte length (>= 0); copies only when `capacity >= required_len`.
/// Insufficient capacity (including `output == NULL, capacity == 0`) leaves `output`
/// byte-for-byte untouched. Failures return `-NRB_*`.
///
/// # Safety
/// `output` addresses `capacity` writable bytes (or is null with `capacity == 0`).
#[no_mangle]
pub unsafe extern "C" fn narwhal_render_bundle_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(NRB_INVALID as i64);
    }
    if !span_is_valid(output, capacity) {
        return -(NRB_INVALID as i64);
    }
    let res = catch_unwind(AssertUnwindSafe(|| -> Result<usize, i32> {
        let (bytes, _read_guard) = {
            let mut store = lock_store()?;
            let idx = lookup_slot(&store, token)?;
            let arc = store
                .slots
                .get(idx)
                .and_then(|s| s.bytes.as_ref())
                .map(Arc::clone)
                .ok_or(NRB_ABSENT)?;
            store.active_reads = store.active_reads.checked_add(1).ok_or(NRB_LIMIT)?;
            (arc, ReadGuard)
        };
        let slice = bytes.as_slice();
        if slice.len() <= capacity && !slice.is_empty() {
            // SAFETY: `capacity >= slice.len()`, non-null checked via `span_is_valid`.
            unsafe {
                std::ptr::copy_nonoverlapping(slice.as_ptr(), output, slice.len());
            }
        }
        Ok(slice.len())
    }));
    match res {
        Ok(Ok(len)) => len as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(NRB_PANIC as i64),
    }
}

/// Release `token` once and retire its generation (`NRB_STALE` on subsequent read/release).
#[no_mangle]
pub extern "C" fn narwhal_render_bundle_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let slot_arc = {
            let mut store = lock_store()?;
            let idx = lookup_slot(&store, token)?;
            let slot = store.slots.get_mut(idx).ok_or(NRB_ABSENT)?;
            let taken = slot.bytes.take();
            store.active_bundles = store.active_bundles.saturating_sub(1);
            taken
        };
        drop(slot_arc);
        Ok(())
    })) {
        Ok(Ok(())) => NRB_OK,
        Ok(Err(status)) => status,
        Err(_) => NRB_PANIC,
    }
}

/// Cancel all active/pending operations in the service (`NRB_CANCELLED` on completion).
#[no_mangle]
pub extern "C" fn narwhal_render_bundle_cancel_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        for cancelled in store.in_flight.values_mut() {
            *cancelled = true;
        }
        Ok(())
    })) {
        Ok(Ok(())) => NRB_OK,
        Ok(Err(status)) => status,
        Err(_) => NRB_PANIC,
    }
}

/// Close and drain the render bundle service.
/// Rejects new extract/replace acquisitions (`NRB_CLOSED`), cancels active/pending ops,
/// and returns `NRB_BUSY` while any in-flight op, active read copy, or unreleased token
/// lease exists (callers must retain/release existing leases and retry). Returns `NRB_OK`
/// once drained.
#[no_mangle]
pub extern "C" fn narwhal_render_bundle_close_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        if store.state == ServiceState::Closed {
            return Ok(());
        }
        store.state = ServiceState::Closing;
        for cancelled in store.in_flight.values_mut() {
            *cancelled = true;
        }
        if !store.in_flight.is_empty() || store.active_bundles > 0 || store.active_reads > 0 {
            return Err(NRB_BUSY);
        }
        for slot in &mut store.slots {
            slot.bytes = None;
        }
        store.sdk = None;
        store.state = ServiceState::Closed;
        Ok(())
    })) {
        Ok(Ok(())) => NRB_OK,
        Ok(Err(status)) => status,
        Err(_) => NRB_PANIC,
    }
}

/// Re-open a fully drained and closed service (returns `NRB_BUSY` if still draining).
#[no_mangle]
pub extern "C" fn narwhal_render_bundle_open_v1() -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = lock_store()?;
        match store.state {
            ServiceState::Open => Ok(()),
            ServiceState::Closing => Err(NRB_BUSY),
            ServiceState::Closed => {
                store.state = ServiceState::Open;
                Ok(())
            }
        }
    })) {
        Ok(Ok(())) => NRB_OK,
        Ok(Err(status)) => status,
        Err(_) => NRB_PANIC,
    }
}
