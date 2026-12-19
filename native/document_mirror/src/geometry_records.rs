// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 native view foundation: owned discriminated SDK geometry and exact-master
//! pages (#675, OURS policy).
//!
//! Each admitted object record is explicitly discriminated:
//! * `SDK_GEOMETRY`: carries an exact openNURBS archive, non-nil object UUID,
//!   supported archive version, and SHA-256 digest.
//! * `OCCT_MASTER`: requires an explicitly owned non-nil paired object UUID,
//!   ASCII key, nonzero generation (checked against `read_generation`), exact
//!   OCCT BinTools bytes (with length and SHA-256 validated), wrapper type,
//!   and JSON-object recipe. Any accompanying SDK mesh/brep proxy is tagged
//!   `DISPLAY_PROXY` and is NEVER authoritative or a substitute for BinTools.
//!
//! All inputs are validated, frozen, and copied into Rust-owned immutable storage
//! on `open_v1` before any token is returned. Missing or inconsistent authority
//! refuses by object UUID with zero partial pages. Payload spans (`SDK_ARCHIVE`,
//! `OCCT_BINTOOLS`, `DISPLAY_PROXY`) carry caller/SDK-serialized opaque bytes
//! validated by length, metadata pairing, and SHA-256 digest (Rust performs no
//! geometry codec parsing). `next_v1` writes complete records into caller
//! capacity (including uninitialized C buffers) with untouched output/cursor on
//! refusal, and `close_v1` cancels pending work and drains active leases (`BUSY`
//! means retain and retry, never free).

use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    mem::MaybeUninit,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;
pub const PAGE_HEADER_SIZE: usize = 48;
pub const PAGE_RECORD_HEADER_SIZE: usize = 160;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const GENERATION_MISMATCH: i32 = 2;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 5;
pub const CORRUPT: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const BUSY: i32 = 9;
pub const CANCELLED: i32 = 10;
pub const BUFFER_TOO_SMALL: i32 = 11;

pub const REPR_SDK_GEOMETRY: u32 = 1;
pub const REPR_OCCT_MASTER: u32 = 2;

pub const SPAN_NONE: u32 = 0;
pub const SPAN_SDK_ARCHIVE: u32 = 1;
pub const SPAN_OCCT_BINTOOLS: u32 = 2;
pub const SPAN_DISPLAY_PROXY: u32 = 3;

pub const FLAG_HAS_DISPLAY_PROXY: u32 = 1 << 0;
pub const FLAG_HAS_RECIPE: u32 = 1 << 1;

/// Supported openNURBS 3DM archive versions admitted by this v1 foundation.
/// OURS: mirrors `mirror.cpp` / `snapshot.rs` supported 3DM archive versions.
pub const SUPPORTED_ARCHIVE_VERSIONS: [u32; 5] = [5, 50, 60, 70, 80];
pub const CANONICAL_ARCHIVE_VERSION: u32 = 80;

// OURS: bounded resource admission limits for v1 geometry-record views.
pub const MAX_RECORDS: usize = 100_000;
pub const MAX_OPEN_VIEWS: usize = 4_096;
pub const MAX_KEY_LEN: usize = 256;
pub const MAX_WRAPPER_LEN: usize = 64;
pub const MAX_RECIPE_LEN: usize = 16 * 1024 * 1024;
pub const MAX_RECORD_PAYLOAD_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_PAGE_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_VIEW_BYTES: usize = 512 * 1024 * 1024;
const MAX_JSON_DEPTH: usize = 64;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NarwhalGeometryRecordInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub repr_kind: u32,
    pub flags: u32,
    pub uuid: [u8; 16],
    pub master_uuid: [u8; 16],
    pub sdk_archive_version: u32,
    pub reserved: u32,
    pub generation: u64,
    pub read_generation: u64,
    pub expected_primary_len: u64,
    pub primary_ptr: *const u8,
    pub primary_len: u64,
    pub primary_sha256: [u8; 32],
    pub key_ptr: *const u8,
    pub key_len: u64,
    pub wrapper_ptr: *const u8,
    pub wrapper_len: u64,
    pub recipe_ptr: *const u8,
    pub recipe_len: u64,
    pub proxy_ptr: *const u8,
    pub proxy_len: u64,
    pub proxy_sha256: [u8; 32],
}

// SAFETY: plain C descriptor data; raw pointers are validated and copied
// synchronously inside `narwhal_geometry_records_open_v1` and never retained.
unsafe impl Send for NarwhalGeometryRecordInputV1 {}
unsafe impl Sync for NarwhalGeometryRecordInputV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NarwhalGeometryRecordsOpenRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub flags: u32,
    pub reserved: u32,
    pub record_count: u64,
    pub records: *const NarwhalGeometryRecordInputV1,
    pub filter_count: u64,
    pub filter_byte_len: u64,
    pub filter_uuids: *const u8,
}

unsafe impl Send for NarwhalGeometryRecordsOpenRequestV1 {}
unsafe impl Sync for NarwhalGeometryRecordsOpenRequestV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NarwhalGeometryRecordsRefusalV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub status: i32,
    pub message_len: u32,
    pub object_uuid: [u8; 16],
    pub message: [u8; 256],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NarwhalGeometryRecordsPageInfoV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub records_written: u32,
    pub remaining_records: u32,
    pub bytes_written: u64,
    pub required_bytes: u64,
    pub cursor_before: u64,
    pub cursor_after: u64,
}

const INPUT_RECORD_SIZE: u32 = std::mem::size_of::<NarwhalGeometryRecordInputV1>() as u32;
const OPEN_REQUEST_SIZE: u32 = std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() as u32;
const REFUSAL_SIZE: u32 = std::mem::size_of::<NarwhalGeometryRecordsRefusalV1>() as u32;
const PAGE_INFO_SIZE: u32 = std::mem::size_of::<NarwhalGeometryRecordsPageInfoV1>() as u32;

const _: () = assert!(std::mem::size_of::<NarwhalGeometryRecordInputV1>() == 224);
const _: () = assert!(std::mem::size_of::<NarwhalGeometryRecordsOpenRequestV1>() == 56);
const _: () = assert!(std::mem::size_of::<NarwhalGeometryRecordsRefusalV1>() == 288);
const _: () = assert!(std::mem::size_of::<NarwhalGeometryRecordsPageInfoV1>() == 48);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometryRecordsError {
    pub status: i32,
    pub object_uuid: Option<[u8; 16]>,
    pub message: String,
}

impl GeometryRecordsError {
    fn new(status: i32, object_uuid: Option<[u8; 16]>, message: impl Into<String>) -> Self {
        Self {
            status,
            object_uuid,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayProxyInput {
    pub archive_version: u32,
    pub archive: Vec<u8>,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeometryReprInput {
    SdkGeometry {
        uuid: [u8; 16],
        archive_version: u32,
        archive: Vec<u8>,
        archive_sha256: [u8; 32],
        expected_len: Option<u64>,
    },
    OcctMaster {
        uuid: [u8; 16],
        master_uuid: [u8; 16],
        generation: u64,
        read_generation: u64,
        expected_bintools_len: u64,
        bintools: Vec<u8>,
        bintools_sha256: [u8; 32],
        key: String,
        wrapper: String,
        recipe: String,
        display_proxy: Option<DisplayProxyInput>,
    },
}

#[derive(Clone, Debug)]
struct OwnedRecord {
    uuid: [u8; 16],
    repr_kind: u32,
    flags: u32,
    primary_span_tag: u32,
    proxy_span_tag: u32,
    sdk_archive_version: u32,
    generation: u64,
    primary: Arc<[u8]>,
    primary_sha256: [u8; 32],
    key: Arc<[u8]>,
    wrapper: Arc<[u8]>,
    recipe: Arc<[u8]>,
    proxy: Arc<[u8]>,
    proxy_sha256: [u8; 32],
    serialized_len: usize,
}

struct ViewState {
    records: Arc<Vec<Arc<OwnedRecord>>>,
    cursor: usize,
    active_leases: u64,
    closing: bool,
}

struct ViewStore {
    next_token: u64,
    views: HashMap<u64, ViewState>,
}

static VIEW_STORE: OnceLock<Mutex<ViewStore>> = OnceLock::new();

fn view_store() -> Result<std::sync::MutexGuard<'static, ViewStore>, i32> {
    VIEW_STORE
        .get_or_init(|| {
            Mutex::new(ViewStore {
                next_token: 1,
                views: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageReadResult {
    pub bytes_written: usize,
    pub required_bytes: usize,
    pub records_written: u32,
    pub remaining_records: u32,
    pub cursor_before: u64,
    pub cursor_after: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextPageError {
    pub status: i32,
    pub required_bytes: Option<usize>,
    pub message: String,
}

/// RAII lease guard holding one active read lease on `view_token` so
/// `close_v1` reports `BUSY` until all leases drain.
pub struct PageLeaseGuard {
    view_token: u64,
    released: bool,
}

impl PageLeaseGuard {
    pub fn view_token(&self) -> u64 {
        self.view_token
    }

    pub fn release(mut self) -> Result<(), i32> {
        self.released = true;
        release_lease_count(self.view_token)
    }
}

impl Drop for PageLeaseGuard {
    fn drop(&mut self) {
        if !self.released {
            let _ = release_lease_count(self.view_token);
        }
    }
}

pub fn format_uuid(uuid: &[u8; 16]) -> String {
    let mut out = String::with_capacity(36);
    for (idx, byte) in uuid.iter().enumerate() {
        if matches!(idx, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

fn hex_nibble(n: u8) -> char {
    match n {
        0..=9 => char::from(b'0' + n),
        10..=15 => char::from(b'a' + (n - 10)),
        _ => '0',
    }
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn is_ascii_graphic_bounded(bytes: &[u8], max_len: usize) -> bool {
    !bytes.is_empty() && bytes.len() <= max_len && bytes.iter().all(u8::is_ascii_graphic)
}

/// Strict UTF-8 JSON object validator (no NUL, bounded depth, no trailing tokens).
fn validate_json_object(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_RECIPE_LEN || bytes.contains(&0) {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut p = JsonParser {
        bytes: text.as_bytes(),
        at: 0,
    };
    p.skip_ws();
    if !p.parse_object(0) {
        return false;
    }
    p.skip_ws();
    p.at == p.bytes.len()
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.at += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn parse_value(&mut self, depth: usize) -> bool {
        if depth > MAX_JSON_DEPTH {
            return false;
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => self.parse_string(),
            Some(b't') => self.expect_bytes(b"true"),
            Some(b'f') => self.expect_bytes(b"false"),
            Some(b'n') => self.expect_bytes(b"null"),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => false,
        }
    }

    fn expect_bytes(&mut self, want: &[u8]) -> bool {
        let Some(end) = self.at.checked_add(want.len()) else {
            return false;
        };
        if self.bytes.get(self.at..end) == Some(want) {
            self.at = end;
            true
        } else {
            false
        }
    }

    fn parse_object(&mut self, depth: usize) -> bool {
        if depth >= MAX_JSON_DEPTH || self.bump() != Some(b'{') {
            return false;
        }
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return true;
        }
        loop {
            self.skip_ws();
            if !self.parse_string() {
                return false;
            }
            self.skip_ws();
            if self.bump() != Some(b':') {
                return false;
            }
            if !self.parse_value(depth + 1) {
                return false;
            }
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return true,
                _ => return false,
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> bool {
        if depth >= MAX_JSON_DEPTH || self.bump() != Some(b'[') {
            return false;
        }
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.at += 1;
            return true;
        }
        loop {
            if !self.parse_value(depth + 1) {
                return false;
            }
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return true,
                _ => return false,
            }
        }
    }

    fn parse_string(&mut self) -> bool {
        if self.bump() != Some(b'"') {
            return false;
        }
        while let Some(b) = self.bump() {
            match b {
                b'"' => return true,
                b'\\' => match self.bump() {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {}
                    Some(b'u') => {
                        for _ in 0..4 {
                            if !matches!(self.bump(), Some(c) if c.is_ascii_hexdigit()) {
                                return false;
                            }
                        }
                    }
                    _ => return false,
                },
                0x00..=0x1f => return false,
                _ => {}
            }
        }
        false
    }

    fn parse_number(&mut self) -> bool {
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.at += 1;
                }
            }
            _ => return false,
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return false;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.at += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return false;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.at += 1;
            }
        }
        true
    }
}

fn admit_owned_record(
    input: &GeometryReprInput,
    total_bytes: &mut usize,
) -> Result<OwnedRecord, GeometryRecordsError> {
    match input {
        GeometryReprInput::SdkGeometry {
            uuid,
            archive_version,
            archive,
            archive_sha256,
            expected_len,
        } => {
            if *uuid == [0u8; 16] {
                return Err(GeometryRecordsError::new(
                    INVALID,
                    Some(*uuid),
                    "SDK_GEOMETRY record has nil object UUID",
                ));
            }
            let uid_str = format_uuid(uuid);
            if archive.is_empty() {
                return Err(GeometryRecordsError::new(
                    ABSENT,
                    Some(*uuid),
                    format!("missing authoritative SDK_GEOMETRY archive payload for {uid_str}"),
                ));
            }
            if archive.len() > MAX_RECORD_PAYLOAD_BYTES {
                return Err(GeometryRecordsError::new(
                    LIMIT,
                    Some(*uuid),
                    format!("SDK_GEOMETRY archive exceeds payload limit for {uid_str}"),
                ));
            }
            if let Some(expected) = expected_len {
                if *expected != archive.len() as u64 {
                    return Err(GeometryRecordsError::new(
                        CORRUPT,
                        Some(*uuid),
                        format!("SDK_GEOMETRY archive length mismatch for {uid_str}"),
                    ));
                }
            }
            if !SUPPORTED_ARCHIVE_VERSIONS.contains(archive_version) {
                return Err(GeometryRecordsError::new(
                    INVALID,
                    Some(*uuid),
                    format!(
                        "unsupported SDK_GEOMETRY archive version {archive_version} for {uid_str}"
                    ),
                ));
            }
            if sha256(archive) != *archive_sha256 {
                return Err(GeometryRecordsError::new(
                    CORRUPT,
                    Some(*uuid),
                    format!("SDK_GEOMETRY archive SHA-256 mismatch for {uid_str}"),
                ));
            }
            let serialized_len = PAGE_RECORD_HEADER_SIZE
                .checked_add(archive.len())
                .filter(|n| *n <= u32::MAX as usize && *n <= MAX_PAGE_BYTES)
                .ok_or_else(|| {
                    GeometryRecordsError::new(
                        LIMIT,
                        Some(*uuid),
                        format!("SDK_GEOMETRY record size overflow for {uid_str}"),
                    )
                })?;
            *total_bytes = total_bytes
                .checked_add(serialized_len)
                .filter(|n| *n <= MAX_VIEW_BYTES)
                .ok_or_else(|| {
                    GeometryRecordsError::new(
                        LIMIT,
                        Some(*uuid),
                        format!("view total byte limit exceeded at {uid_str}"),
                    )
                })?;
            Ok(OwnedRecord {
                uuid: *uuid,
                repr_kind: REPR_SDK_GEOMETRY,
                flags: 0,
                primary_span_tag: SPAN_SDK_ARCHIVE,
                proxy_span_tag: SPAN_NONE,
                sdk_archive_version: *archive_version,
                generation: 0,
                primary: Arc::from(archive.as_slice()),
                primary_sha256: *archive_sha256,
                key: Arc::from([] as [u8; 0]),
                wrapper: Arc::from([] as [u8; 0]),
                recipe: Arc::from([] as [u8; 0]),
                proxy: Arc::from([] as [u8; 0]),
                proxy_sha256: [0u8; 32],
                serialized_len,
            })
        }
        GeometryReprInput::OcctMaster {
            uuid,
            master_uuid,
            generation,
            read_generation,
            expected_bintools_len,
            bintools,
            bintools_sha256,
            key,
            wrapper,
            recipe,
            display_proxy,
        } => {
            if *uuid == [0u8; 16] {
                return Err(GeometryRecordsError::new(
                    INVALID,
                    Some(*uuid),
                    "OCCT_MASTER record has nil object UUID",
                ));
            }
            let uid_str = format_uuid(uuid);
            if *master_uuid == [0u8; 16] || *master_uuid != *uuid {
                return Err(GeometryRecordsError::new(
                    INVALID,
                    Some(*uuid),
                    format!("OCCT_MASTER master UUID pairing mismatch for {uid_str}"),
                ));
            }
            // OURS (#675): BinTools is the authoritative exact solid payload.
            // A proxy archive, key, or recipe alone can never recover or
            // substitute for a missing master payload. Check absent BinTools
            // before generation so unrecovered masters always refuse ABSENT.
            if bintools.is_empty() {
                return Err(GeometryRecordsError::new(
                    ABSENT,
                    Some(*uuid),
                    format!("missing authoritative OCCT_MASTER BinTools payload for {uid_str}"),
                ));
            }
            if *generation == 0 || *read_generation != *generation {
                return Err(GeometryRecordsError::new(
                    GENERATION_MISMATCH,
                    Some(*uuid),
                    format!("OCCT_MASTER generation mismatch or zero generation for {uid_str}"),
                ));
            }
            if bintools.len() > MAX_RECORD_PAYLOAD_BYTES {
                return Err(GeometryRecordsError::new(
                    LIMIT,
                    Some(*uuid),
                    format!("OCCT_MASTER BinTools exceeds payload limit for {uid_str}"),
                ));
            }
            if *expected_bintools_len != bintools.len() as u64 {
                return Err(GeometryRecordsError::new(
                    CORRUPT,
                    Some(*uuid),
                    format!("OCCT_MASTER BinTools length mismatch for {uid_str}"),
                ));
            }
            if sha256(bintools) != *bintools_sha256 {
                return Err(GeometryRecordsError::new(
                    CORRUPT,
                    Some(*uuid),
                    format!("OCCT_MASTER BinTools SHA-256 mismatch for {uid_str}"),
                ));
            }
            if !is_ascii_graphic_bounded(key.as_bytes(), MAX_KEY_LEN) {
                return Err(GeometryRecordsError::new(
                    INVALID,
                    Some(*uuid),
                    format!("OCCT_MASTER key is invalid or out of bounds for {uid_str}"),
                ));
            }
            if !is_ascii_graphic_bounded(wrapper.as_bytes(), MAX_WRAPPER_LEN) {
                return Err(GeometryRecordsError::new(
                    INVALID,
                    Some(*uuid),
                    format!("OCCT_MASTER wrapper is invalid or out of bounds for {uid_str}"),
                ));
            }
            if !validate_json_object(recipe.as_bytes()) {
                return Err(GeometryRecordsError::new(
                    INVALID,
                    Some(*uuid),
                    format!("OCCT_MASTER recipe must be a valid UTF-8 JSON object for {uid_str}"),
                ));
            }
            let (proxy_arc, proxy_sha, proxy_tag, sdk_archive_version, proxy_flag): (
                Arc<[u8]>,
                [u8; 32],
                u32,
                u32,
                u32,
            ) = match display_proxy {
                Some(proxy) => {
                    if proxy.archive.is_empty() {
                        return Err(GeometryRecordsError::new(
                            INVALID,
                            Some(*uuid),
                            format!("OCCT_MASTER empty DISPLAY_PROXY payload for {uid_str}"),
                        ));
                    }
                    if proxy.archive.len() > MAX_RECORD_PAYLOAD_BYTES {
                        return Err(GeometryRecordsError::new(
                            LIMIT,
                            Some(*uuid),
                            format!("OCCT_MASTER DISPLAY_PROXY exceeds limit for {uid_str}"),
                        ));
                    }
                    if !SUPPORTED_ARCHIVE_VERSIONS.contains(&proxy.archive_version) {
                        return Err(GeometryRecordsError::new(
                                INVALID,
                                Some(*uuid),
                                format!(
                                    "OCCT_MASTER unsupported DISPLAY_PROXY archive version {} for {uid_str}",
                                    proxy.archive_version
                                ),
                            ));
                    }
                    if sha256(&proxy.archive) != proxy.sha256 {
                        return Err(GeometryRecordsError::new(
                            CORRUPT,
                            Some(*uuid),
                            format!("OCCT_MASTER DISPLAY_PROXY SHA-256 mismatch for {uid_str}"),
                        ));
                    }
                    (
                        Arc::from(proxy.archive.as_slice()),
                        proxy.sha256,
                        SPAN_DISPLAY_PROXY,
                        proxy.archive_version,
                        FLAG_HAS_DISPLAY_PROXY,
                    )
                }
                None => (Arc::from([] as [u8; 0]), [0u8; 32], SPAN_NONE, 0, 0),
            };

            let payload_len = bintools
                .len()
                .checked_add(key.len())
                .and_then(|n| n.checked_add(wrapper.len()))
                .and_then(|n| n.checked_add(recipe.len()))
                .and_then(|n| n.checked_add(proxy_arc.len()))
                .ok_or_else(|| {
                    GeometryRecordsError::new(
                        LIMIT,
                        Some(*uuid),
                        format!("OCCT_MASTER payload overflow for {uid_str}"),
                    )
                })?;
            let serialized_len = PAGE_RECORD_HEADER_SIZE
                .checked_add(payload_len)
                .filter(|n| *n <= u32::MAX as usize && *n <= MAX_PAGE_BYTES)
                .ok_or_else(|| {
                    GeometryRecordsError::new(
                        LIMIT,
                        Some(*uuid),
                        format!("OCCT_MASTER record size overflow for {uid_str}"),
                    )
                })?;
            *total_bytes = total_bytes
                .checked_add(serialized_len)
                .filter(|n| *n <= MAX_VIEW_BYTES)
                .ok_or_else(|| {
                    GeometryRecordsError::new(
                        LIMIT,
                        Some(*uuid),
                        format!("view total byte limit exceeded at {uid_str}"),
                    )
                })?;
            Ok(OwnedRecord {
                uuid: *uuid,
                repr_kind: REPR_OCCT_MASTER,
                flags: proxy_flag | FLAG_HAS_RECIPE,
                primary_span_tag: SPAN_OCCT_BINTOOLS,
                proxy_span_tag: proxy_tag,
                sdk_archive_version,
                generation: *generation,
                primary: Arc::from(bintools.as_slice()),
                primary_sha256: *bintools_sha256,
                key: Arc::from(key.as_bytes()),
                wrapper: Arc::from(wrapper.as_bytes()),
                recipe: Arc::from(recipe.as_bytes()),
                proxy: proxy_arc,
                proxy_sha256: proxy_sha,
                serialized_len,
            })
        }
    }
}

fn input_uuid(input: &GeometryReprInput) -> [u8; 16] {
    match input {
        GeometryReprInput::SdkGeometry { uuid, .. }
        | GeometryReprInput::OcctMaster { uuid, .. } => *uuid,
    }
}

/// Safe Rust wrapper: validate, freeze, and admit requested inputs into an owned
/// immutable view, returning a nonzero generation-tagged view token.
///
/// When `filter_uuids` is `Some`, every input UUID must still be non-nil and
/// unique, every filter UUID must exist in `inputs` (`ABSENT` naming the unknown
/// UUID otherwise), and only the selected records are admitted.
pub fn open_view(
    inputs: &[GeometryReprInput],
    filter_uuids: Option<&[[u8; 16]]>,
) -> Result<u64, GeometryRecordsError> {
    if inputs.len() > MAX_RECORDS {
        return Err(GeometryRecordsError::new(
            LIMIT,
            None,
            "input record count exceeds MAX_RECORDS",
        ));
    }
    let mut by_uuid: HashMap<[u8; 16], usize> = HashMap::with_capacity(inputs.len());
    for (idx, input) in inputs.iter().enumerate() {
        let uuid = input_uuid(input);
        if uuid == [0u8; 16] {
            return Err(GeometryRecordsError::new(
                INVALID,
                Some(uuid),
                "input record has nil object UUID",
            ));
        }
        if by_uuid.insert(uuid, idx).is_some() {
            let uid_str = format_uuid(&uuid);
            return Err(GeometryRecordsError::new(
                INVALID,
                Some(uuid),
                format!("duplicate input object UUID {uid_str}"),
            ));
        }
    }

    let selected_indices: Vec<usize> = match filter_uuids {
        None => (0..inputs.len()).collect(),
        Some(filter) => {
            if filter.len() > MAX_RECORDS {
                return Err(GeometryRecordsError::new(
                    LIMIT,
                    None,
                    "filter UUID count exceeds MAX_RECORDS",
                ));
            }
            let mut seen_filter = HashSet::with_capacity(filter.len());
            let mut chosen = Vec::with_capacity(filter.len());
            for uuid in filter {
                if *uuid == [0u8; 16] {
                    return Err(GeometryRecordsError::new(
                        INVALID,
                        Some(*uuid),
                        "filter contains nil UUID",
                    ));
                }
                if !seen_filter.insert(*uuid) {
                    let uid_str = format_uuid(uuid);
                    return Err(GeometryRecordsError::new(
                        INVALID,
                        Some(*uuid),
                        format!("duplicate filter UUID {uid_str}"),
                    ));
                }
                let Some(&idx) = by_uuid.get(uuid) else {
                    let uid_str = format_uuid(uuid);
                    return Err(GeometryRecordsError::new(
                        ABSENT,
                        Some(*uuid),
                        format!("unknown object UUID {uid_str}"),
                    ));
                };
                chosen.push(idx);
            }
            chosen
        }
    };

    let mut total_bytes: usize = 0;
    let mut final_records = Vec::with_capacity(selected_indices.len());
    for idx in selected_indices {
        let Some(input) = inputs.get(idx) else {
            return Err(GeometryRecordsError::new(
                PANIC,
                None,
                "internal record index out of bounds",
            ));
        };
        let record = admit_owned_record(input, &mut total_bytes)?;
        final_records.push(Arc::new(record));
    }

    let mut store = view_store().map_err(|status| {
        GeometryRecordsError::new(status, None, "geometry records store mutex poisoned")
    })?;
    if store.views.len() >= MAX_OPEN_VIEWS {
        return Err(GeometryRecordsError::new(
            LIMIT,
            None,
            "maximum open geometry views reached",
        ));
    }
    let mut token = store.next_token;
    while token == 0 || store.views.contains_key(&token) {
        token = token.checked_add(1).ok_or_else(|| {
            GeometryRecordsError::new(LIMIT, None, "geometry view token space exhausted")
        })?;
    }
    store.next_token = token.checked_add(1).ok_or_else(|| {
        GeometryRecordsError::new(LIMIT, None, "geometry view token space exhausted")
    })?;
    store.views.insert(
        token,
        ViewState {
            records: Arc::new(final_records),
            cursor: 0,
            active_leases: 0,
            closing: false,
        },
    );
    Ok(token)
}

fn release_lease_count(view_token: u64) -> Result<(), i32> {
    let mut store = view_store()?;
    if let Some(view) = store.views.get_mut(&view_token) {
        view.active_leases = view.active_leases.saturating_sub(1);
    }
    Ok(())
}

/// Acquire an explicit active lease on `view_token`. While any lease is held,
/// `close_view` transitions the view to closing (`CANCELLED` for new reads) and
/// returns `BUSY` until all leases are released.
pub fn acquire_page_lease(view_token: u64) -> Result<PageLeaseGuard, i32> {
    if view_token == 0 {
        return Err(ABSENT);
    }
    let mut store = view_store()?;
    let view = store.views.get_mut(&view_token).ok_or(ABSENT)?;
    if view.closing {
        return Err(CANCELLED);
    }
    view.active_leases = view.active_leases.checked_add(1).ok_or(LIMIT)?;
    Ok(PageLeaseGuard {
        view_token,
        released: false,
    })
}

fn copy_at(out: &mut [MaybeUninit<u8>], offset: usize, src: &[u8]) -> Option<usize> {
    let end = offset.checked_add(src.len())?;
    let dst = out.get_mut(offset..end)?;
    for (slot, &byte) in dst.iter_mut().zip(src.iter()) {
        slot.write(byte);
    }
    Some(end)
}

fn put_u32(out: &mut [MaybeUninit<u8>], offset: usize, value: u32) -> bool {
    copy_at(out, offset, &value.to_le_bytes()).is_some()
}

fn put_u64(out: &mut [MaybeUninit<u8>], offset: usize, value: u64) -> bool {
    copy_at(out, offset, &value.to_le_bytes()).is_some()
}

fn serialize_page(
    out: &mut [MaybeUninit<u8>],
    view_token: u64,
    cursor_before: usize,
    total_records: usize,
    selected: &[Arc<OwnedRecord>],
    page_bytes: usize,
) -> bool {
    let record_count = selected.len() as u32;
    let remaining = total_records.saturating_sub(cursor_before + selected.len()) as u32;
    if !put_u32(out, 0, ABI_VERSION)
        || !put_u32(out, 4, PAGE_HEADER_SIZE as u32)
        || !put_u64(out, 8, view_token)
        || !put_u64(out, 16, cursor_before as u64)
        || !put_u64(out, 24, page_bytes as u64)
        || !put_u32(out, 32, record_count)
        || !put_u32(out, 36, total_records as u32)
        || !put_u32(out, 40, remaining)
        || !put_u32(out, 44, 0)
    {
        return false;
    }
    let mut at = PAGE_HEADER_SIZE;
    for rec in selected {
        let Some(rec_end) = at.checked_add(rec.serialized_len) else {
            return false;
        };
        let Some(rec_buf) = out.get_mut(at..rec_end) else {
            return false;
        };
        if !put_u32(rec_buf, 0, ABI_VERSION)
            || !put_u32(rec_buf, 4, rec.serialized_len as u32)
            || !put_u32(rec_buf, 8, rec.repr_kind)
            || !put_u32(rec_buf, 12, rec.flags)
            || copy_at(rec_buf, 16, &rec.uuid).is_none()
            || !put_u32(rec_buf, 32, rec.primary_span_tag)
            || !put_u32(rec_buf, 36, rec.proxy_span_tag)
            || !put_u32(rec_buf, 40, rec.sdk_archive_version)
            || !put_u32(rec_buf, 44, 0)
            || !put_u64(rec_buf, 48, rec.generation)
            || !put_u64(rec_buf, 56, rec.primary.len() as u64)
            || !put_u64(rec_buf, 64, rec.key.len() as u64)
            || !put_u64(rec_buf, 72, rec.wrapper.len() as u64)
            || !put_u64(rec_buf, 80, rec.recipe.len() as u64)
            || !put_u64(rec_buf, 88, rec.proxy.len() as u64)
            || copy_at(rec_buf, 96, &rec.primary_sha256).is_none()
            || copy_at(rec_buf, 128, &rec.proxy_sha256).is_none()
        {
            return false;
        }
        let mut body_at = PAGE_RECORD_HEADER_SIZE;
        for span in [
            &rec.primary,
            &rec.key,
            &rec.wrapper,
            &rec.recipe,
            &rec.proxy,
        ] {
            let Some(next) = copy_at(rec_buf, body_at, span) else {
                return false;
            };
            body_at = next;
        }
        if body_at != rec.serialized_len {
            return false;
        }
        at = rec_end;
    }
    at == page_bytes
}

/// Safe Rust wrapper: read the next bounded immutable page into `output`.
/// On refusal (`BUFFER_TOO_SMALL`, `ABSENT`, `CANCELLED`, `BUSY`, `INVALID`),
/// `output` and the internal view cursor remain untouched.
pub fn next_page(
    view_token: u64,
    max_records: u32,
    output: &mut [u8],
) -> Result<PageReadResult, NextPageError> {
    // SAFETY: `MaybeUninit<u8>` has the same layout as `u8`; `next_page_uninit`
    // only writes initialized bytes and never writes uninitialized values.
    let uninit = unsafe {
        std::slice::from_raw_parts_mut(output.as_mut_ptr().cast::<MaybeUninit<u8>>(), output.len())
    };
    next_page_uninit(view_token, max_records, uninit)
}

fn next_page_uninit(
    view_token: u64,
    max_records: u32,
    output: &mut [MaybeUninit<u8>],
) -> Result<PageReadResult, NextPageError> {
    if output.len() > MAX_PAGE_BYTES {
        return Err(NextPageError {
            status: LIMIT,
            required_bytes: None,
            message: "caller page buffer exceeds MAX_PAGE_BYTES".into(),
        });
    }
    if view_token == 0 {
        return Err(NextPageError {
            status: ABSENT,
            required_bytes: None,
            message: "invalid view token 0".into(),
        });
    }

    let (records_arc, cursor_before, total_records, selected, page_bytes, _lease_guard) = {
        let mut store = view_store().map_err(|status| NextPageError {
            status,
            required_bytes: None,
            message: "geometry records store mutex poisoned".into(),
        })?;
        let view = store
            .views
            .get_mut(&view_token)
            .ok_or_else(|| NextPageError {
                status: ABSENT,
                required_bytes: None,
                message: "unknown or closed view token".into(),
            })?;
        if view.closing {
            return Err(NextPageError {
                status: CANCELLED,
                required_bytes: None,
                message: "view is closing or cancelled".into(),
            });
        }
        if view.active_leases > 0 {
            return Err(NextPageError {
                status: BUSY,
                required_bytes: None,
                message: "view has an active page lease".into(),
            });
        }
        let total_records = view.records.len();
        let cursor_before = view.cursor;
        let min_required = if cursor_before >= total_records {
            PAGE_HEADER_SIZE
        } else {
            let Some(rec) = view.records.get(cursor_before) else {
                return Err(NextPageError {
                    status: PANIC,
                    required_bytes: None,
                    message: "internal cursor out of bounds".into(),
                });
            };
            PAGE_HEADER_SIZE.saturating_add(rec.serialized_len)
        };
        if output.len() < min_required {
            return Err(NextPageError {
                status: BUFFER_TOO_SMALL,
                required_bytes: Some(min_required),
                message: "caller capacity smaller than required page size".into(),
            });
        }

        let mut used = PAGE_HEADER_SIZE;
        let mut selected = Vec::new();
        let limit = if max_records == 0 {
            usize::MAX
        } else {
            max_records as usize
        };
        for rec in view.records.iter().skip(cursor_before) {
            if selected.len() >= limit {
                break;
            }
            let Some(next_used) = used.checked_add(rec.serialized_len) else {
                break;
            };
            if next_used > output.len() {
                break;
            }
            selected.push(rec.clone());
            used = next_used;
        }

        view.active_leases = 1;
        let guard = PageLeaseGuard {
            view_token,
            released: false,
        };
        (
            view.records.clone(),
            cursor_before,
            total_records,
            selected,
            used,
            guard,
        )
    };

    let _ = &records_arc;
    let Some(dst) = output.get_mut(..page_bytes) else {
        return Err(NextPageError {
            status: BUFFER_TOO_SMALL,
            required_bytes: Some(page_bytes),
            message: "output buffer slice mismatch".into(),
        });
    };
    if !serialize_page(
        dst,
        view_token,
        cursor_before,
        total_records,
        &selected,
        page_bytes,
    ) {
        return Err(NextPageError {
            status: PANIC,
            required_bytes: None,
            message: "internal page serialization failure".into(),
        });
    }

    let cursor_after = cursor_before + selected.len();
    {
        let mut store = view_store().map_err(|status| NextPageError {
            status,
            required_bytes: None,
            message: "geometry records store mutex poisoned".into(),
        })?;
        if let Some(view) = store.views.get_mut(&view_token) {
            view.cursor = cursor_after;
        }
    }
    let remaining_records = total_records.saturating_sub(cursor_after) as u32;
    Ok(PageReadResult {
        bytes_written: page_bytes,
        required_bytes: page_bytes,
        records_written: selected.len() as u32,
        remaining_records,
        cursor_before: cursor_before as u64,
        cursor_after: cursor_after as u64,
    })
}

/// Close and drain a geometry view. Rejects new acquisitions (`CANCELLED`),
/// cancels remaining pending records, and drains active leases before freeing.
/// Returns `BUSY` (9) if any lease is active (retain/retry; never frees).
pub fn close_view(view_token: u64) -> Result<(), i32> {
    if view_token == 0 {
        return Err(ABSENT);
    }
    let mut store = view_store()?;
    let view = store.views.get_mut(&view_token).ok_or(ABSENT)?;
    view.closing = true;
    if view.active_leases > 0 {
        return Err(BUSY);
    }
    store.views.remove(&view_token);
    Ok(())
}

// ---------------------------------------------------------------- C ABI helpers

fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

fn is_aligned_mut<T>(ptr: *mut T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

fn span_is_valid<T>(pointer: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if pointer.is_null() || !is_aligned(pointer) {
        return false;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (pointer as usize).checked_add(bytes).is_some()
}

fn mut_span_is_valid(pointer: *mut u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if pointer.is_null() {
        return false;
    }
    len <= isize::MAX as usize && (pointer as usize).checked_add(len).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

unsafe fn copy_bytes_checked(ptr: *const u8, len: u64) -> Result<Vec<u8>, i32> {
    let Ok(len_usize) = usize::try_from(len) else {
        return Err(LIMIT);
    };
    if len_usize > MAX_RECORD_PAYLOAD_BYTES {
        return Err(LIMIT);
    }
    if !span_is_valid(ptr, len_usize) {
        return Err(INVALID);
    }
    if len_usize == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: `span_is_valid` verified non-null, within `isize::MAX`, no wrap.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len_usize) };
    Ok(slice.to_vec())
}

fn write_refusal(refusal: *mut NarwhalGeometryRecordsRefusalV1, err: &GeometryRecordsError) {
    if refusal.is_null() {
        return;
    }
    let uuid = err.object_uuid.unwrap_or([0u8; 16]);
    let mut message = [0u8; 256];
    let raw = err.message.as_bytes();
    let copy_len = raw.len().min(message.len().saturating_sub(1));
    if let (Some(dst), Some(src)) = (message.get_mut(..copy_len), raw.get(..copy_len)) {
        dst.copy_from_slice(src);
    }
    let out = NarwhalGeometryRecordsRefusalV1 {
        abi_version: ABI_VERSION,
        record_size: REFUSAL_SIZE,
        status: err.status,
        message_len: copy_len as u32,
        object_uuid: uuid,
        message,
    };
    // SAFETY: caller's `refusal` was validated non-null, aligned, ABI-valid, and
    // non-overlapping before reaching any error path.
    unsafe { std::ptr::write(refusal, out) };
}

fn validate_refusal_out(
    refusal: *mut NarwhalGeometryRecordsRefusalV1,
    view_token: *mut u64,
    request_addr: usize,
) -> bool {
    if refusal.is_null() {
        return true;
    }
    if !is_aligned_mut(refusal) {
        return false;
    }
    let refusal_addr = refusal as usize;
    let refusal_size = REFUSAL_SIZE as usize;
    if ranges_overlap(
        refusal_addr,
        refusal_size,
        view_token as usize,
        std::mem::size_of::<u64>(),
    ) || ranges_overlap(
        refusal_addr,
        refusal_size,
        request_addr,
        OPEN_REQUEST_SIZE as usize,
    ) {
        return false;
    }
    // SAFETY: non-null and aligned; reading leading header fields only.
    let (abi, size) = unsafe {
        (
            std::ptr::read_unaligned(refusal.cast::<u32>()),
            std::ptr::read_unaligned(refusal.cast::<u32>().add(1)),
        )
    };
    abi == ABI_VERSION && size == REFUSAL_SIZE
}

struct OpenRefusalErr {
    err: GeometryRecordsError,
    refusal_safe: bool,
}

impl OpenRefusalErr {
    fn safe(err: GeometryRecordsError) -> Self {
        Self {
            err,
            refusal_safe: true,
        }
    }

    fn unsafe_alias(err: GeometryRecordsError) -> Self {
        Self {
            err,
            refusal_safe: false,
        }
    }
}

fn check_span_and_alias(
    ptr: *const u8,
    len: u64,
    uuid: Option<[u8; 16]>,
    token_addr: usize,
    refusal_addr: Option<usize>,
    label: &str,
) -> Result<usize, OpenRefusalErr> {
    let Ok(len_u) = usize::try_from(len) else {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            LIMIT,
            uuid,
            format!("{label} length overflows usize"),
        )));
    };
    if len_u == 0 {
        return Ok(0);
    }
    if !span_is_valid(ptr, len_u) {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            uuid,
            format!("invalid {label} span"),
        )));
    }
    if ranges_overlap(token_addr, std::mem::size_of::<u64>(), ptr as usize, len_u) {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            uuid,
            format!("{label} span aliases view_token"),
        )));
    }
    if let Some(r_addr) = refusal_addr {
        if ranges_overlap(r_addr, REFUSAL_SIZE as usize, ptr as usize, len_u) {
            return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
                INVALID,
                uuid,
                format!("{label} span aliases refusal output"),
            )));
        }
    }
    Ok(len_u)
}

unsafe fn convert_c_inputs(
    request: &NarwhalGeometryRecordsOpenRequestV1,
    view_token: *mut u64,
    refusal: *mut NarwhalGeometryRecordsRefusalV1,
) -> Result<Vec<GeometryReprInput>, OpenRefusalErr> {
    let token_addr = view_token as usize;
    let refusal_addr = (!refusal.is_null()).then_some(refusal as usize);

    if request.flags != 0 || request.reserved != 0 {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            None,
            "open request has unsupported flags or nonzero reserved field",
        )));
    }
    let Ok(record_count) = usize::try_from(request.record_count) else {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            LIMIT,
            None,
            "record_count overflows platform usize",
        )));
    };
    if record_count > MAX_RECORDS {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            LIMIT,
            None,
            "record_count exceeds MAX_RECORDS",
        )));
    }
    if !span_is_valid(request.records, record_count) {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            None,
            "invalid records array span or alignment",
        )));
    }
    let records_bytes = record_count
        .checked_mul(INPUT_RECORD_SIZE as usize)
        .ok_or_else(|| {
            OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
                LIMIT,
                None,
                "records array byte overflow",
            ))
        })?;
    if ranges_overlap(
        token_addr,
        std::mem::size_of::<u64>(),
        request.records as usize,
        records_bytes,
    ) || refusal_addr.is_some_and(|r| {
        ranges_overlap(
            r,
            REFUSAL_SIZE as usize,
            request.records as usize,
            records_bytes,
        )
    }) {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            None,
            "records span aliases output buffer",
        )));
    }

    let Some(expected_filter_bytes) = request.filter_count.checked_mul(16) else {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            LIMIT,
            None,
            "filter_count * 16 overflow",
        )));
    };
    if expected_filter_bytes != request.filter_byte_len {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            None,
            "filter_byte_len does not equal filter_count * 16",
        )));
    }
    let Ok(filter_count) = usize::try_from(request.filter_count) else {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            LIMIT,
            None,
            "filter_count overflows platform usize",
        )));
    };
    if filter_count > MAX_RECORDS {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            LIMIT,
            None,
            "filter_count exceeds MAX_RECORDS",
        )));
    }
    let Ok(filter_len) = usize::try_from(expected_filter_bytes) else {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            LIMIT,
            None,
            "filter_byte_len overflows platform usize",
        )));
    };
    if !span_is_valid(request.filter_uuids, filter_len) {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            None,
            "invalid filter_uuids span",
        )));
    }
    if ranges_overlap(
        token_addr,
        std::mem::size_of::<u64>(),
        request.filter_uuids as usize,
        filter_len,
    ) || refusal_addr.is_some_and(|r| {
        ranges_overlap(
            r,
            REFUSAL_SIZE as usize,
            request.filter_uuids as usize,
            filter_len,
        )
    }) {
        return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
            INVALID,
            None,
            "filter_uuids span aliases output buffer",
        )));
    }

    let raw_records = if record_count == 0 {
        &[]
    } else {
        // SAFETY: `span_is_valid` checked alignment, non-null, and size.
        unsafe { std::slice::from_raw_parts(request.records, record_count) }
    };

    // Pass 1: verify every record header and payload span/non-overlap before
    // allowing refusal writes or allocating any payload memory.
    for rec in raw_records {
        if rec.abi_version != ABI_VERSION || rec.record_size != INPUT_RECORD_SIZE {
            return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
                INVALID,
                Some(rec.uuid),
                "invalid input record ABI version or record_size",
            )));
        }
        if rec.reserved != 0 {
            return Err(OpenRefusalErr::unsafe_alias(GeometryRecordsError::new(
                INVALID,
                Some(rec.uuid),
                "nonzero reserved field in input record",
            )));
        }
        check_span_and_alias(
            rec.primary_ptr,
            rec.primary_len,
            Some(rec.uuid),
            token_addr,
            refusal_addr,
            "primary",
        )?;
        check_span_and_alias(
            rec.key_ptr,
            rec.key_len,
            Some(rec.uuid),
            token_addr,
            refusal_addr,
            "key",
        )?;
        check_span_and_alias(
            rec.wrapper_ptr,
            rec.wrapper_len,
            Some(rec.uuid),
            token_addr,
            refusal_addr,
            "wrapper",
        )?;
        check_span_and_alias(
            rec.recipe_ptr,
            rec.recipe_len,
            Some(rec.uuid),
            token_addr,
            refusal_addr,
            "recipe",
        )?;
        check_span_and_alias(
            rec.proxy_ptr,
            rec.proxy_len,
            Some(rec.uuid),
            token_addr,
            refusal_addr,
            "proxy",
        )?;
    }

    // All input spans and refusal are now confirmed disjoint; errors from here
    // onward may safely write diagnostics into `*refusal`.
    let mut by_uuid: HashMap<[u8; 16], usize> = HashMap::with_capacity(record_count);
    for (idx, rec) in raw_records.iter().enumerate() {
        if rec.uuid == [0u8; 16] {
            return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                INVALID,
                Some(rec.uuid),
                "input record has nil object UUID",
            )));
        }
        if by_uuid.insert(rec.uuid, idx).is_some() {
            let uid_str = format_uuid(&rec.uuid);
            return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                INVALID,
                Some(rec.uuid),
                format!("duplicate input object UUID {uid_str}"),
            )));
        }
    }

    let selected_indices: Vec<usize> = if filter_count == 0 {
        (0..record_count).collect()
    } else {
        // SAFETY: `span_is_valid` checked non-null and exact `filter_len`.
        let raw_filter = unsafe { std::slice::from_raw_parts(request.filter_uuids, filter_len) };
        let mut seen_filter = HashSet::with_capacity(filter_count);
        let mut chosen = Vec::with_capacity(filter_count);
        for chunk in raw_filter.chunks_exact(16) {
            let mut id = [0u8; 16];
            id.copy_from_slice(chunk);
            if id == [0u8; 16] {
                return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                    INVALID,
                    Some(id),
                    "filter contains nil UUID",
                )));
            }
            if !seen_filter.insert(id) {
                let uid_str = format_uuid(&id);
                return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                    INVALID,
                    Some(id),
                    format!("duplicate filter UUID {uid_str}"),
                )));
            }
            let Some(&idx) = by_uuid.get(&id) else {
                let uid_str = format_uuid(&id);
                return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                    ABSENT,
                    Some(id),
                    format!("unknown object UUID {uid_str}"),
                )));
            };
            chosen.push(idx);
        }
        chosen
    };

    // Enforce per-field limits and total view byte budget on selected records
    // BEFORE allocating or copying any payload.
    let mut precheck_total_bytes: usize = 0;
    for &idx in &selected_indices {
        let Some(rec) = raw_records.get(idx) else {
            return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                PANIC,
                None,
                "internal selected record index out of bounds",
            )));
        };
        let uid_str = format_uuid(&rec.uuid);
        for (len, max_len, label) in [
            (rec.primary_len, MAX_RECORD_PAYLOAD_BYTES, "primary"),
            (rec.key_len, MAX_KEY_LEN, "key"),
            (rec.wrapper_len, MAX_WRAPPER_LEN, "wrapper"),
            (rec.recipe_len, MAX_RECIPE_LEN, "recipe"),
            (rec.proxy_len, MAX_RECORD_PAYLOAD_BYTES, "proxy"),
        ] {
            if len > max_len as u64 {
                return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                    LIMIT,
                    Some(rec.uuid),
                    format!("{label} exceeds maximum bound for {uid_str}"),
                )));
            }
        }
        let record_total = (PAGE_RECORD_HEADER_SIZE as u64)
            .checked_add(rec.primary_len)
            .and_then(|n| n.checked_add(rec.key_len))
            .and_then(|n| n.checked_add(rec.wrapper_len))
            .and_then(|n| n.checked_add(rec.recipe_len))
            .and_then(|n| n.checked_add(rec.proxy_len))
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n <= u32::MAX as usize && n <= MAX_PAGE_BYTES)
            .ok_or_else(|| {
                OpenRefusalErr::safe(GeometryRecordsError::new(
                    LIMIT,
                    Some(rec.uuid),
                    format!("record serialized size exceeds page limit for {uid_str}"),
                ))
            })?;
        precheck_total_bytes = precheck_total_bytes
            .checked_add(record_total)
            .filter(|&n| n <= MAX_VIEW_BYTES)
            .ok_or_else(|| {
                OpenRefusalErr::safe(GeometryRecordsError::new(
                    LIMIT,
                    Some(rec.uuid),
                    format!("view total byte limit exceeded at {uid_str}"),
                ))
            })?;
    }

    let mut inputs = Vec::with_capacity(selected_indices.len());
    for idx in selected_indices {
        let Some(rec) = raw_records.get(idx) else {
            return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                PANIC,
                None,
                "internal selected record index out of bounds",
            )));
        };
        let primary =
            unsafe { copy_bytes_checked(rec.primary_ptr, rec.primary_len) }.map_err(|s| {
                OpenRefusalErr::safe(GeometryRecordsError::new(
                    s,
                    Some(rec.uuid),
                    "invalid primary payload span",
                ))
            })?;
        let key_bytes = unsafe { copy_bytes_checked(rec.key_ptr, rec.key_len) }.map_err(|s| {
            OpenRefusalErr::safe(GeometryRecordsError::new(
                s,
                Some(rec.uuid),
                "invalid key span",
            ))
        })?;
        let wrapper_bytes = unsafe { copy_bytes_checked(rec.wrapper_ptr, rec.wrapper_len) }
            .map_err(|s| {
                OpenRefusalErr::safe(GeometryRecordsError::new(
                    s,
                    Some(rec.uuid),
                    "invalid wrapper span",
                ))
            })?;
        let recipe_bytes =
            unsafe { copy_bytes_checked(rec.recipe_ptr, rec.recipe_len) }.map_err(|s| {
                OpenRefusalErr::safe(GeometryRecordsError::new(
                    s,
                    Some(rec.uuid),
                    "invalid recipe span",
                ))
            })?;
        let proxy_bytes =
            unsafe { copy_bytes_checked(rec.proxy_ptr, rec.proxy_len) }.map_err(|s| {
                OpenRefusalErr::safe(GeometryRecordsError::new(
                    s,
                    Some(rec.uuid),
                    "invalid proxy span",
                ))
            })?;

        let uid_str = format_uuid(&rec.uuid);
        match rec.repr_kind {
            REPR_SDK_GEOMETRY => {
                if rec.flags != 0
                    || rec.master_uuid != [0u8; 16]
                    || rec.generation != 0
                    || rec.read_generation != 0
                    || !key_bytes.is_empty()
                    || !wrapper_bytes.is_empty()
                    || !recipe_bytes.is_empty()
                    || !proxy_bytes.is_empty()
                    || rec.proxy_sha256 != [0u8; 32]
                {
                    return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                        INVALID,
                        Some(rec.uuid),
                        format!(
                            "SDK_GEOMETRY record carries forbidden master/proxy fields for {uid_str}"
                        ),
                    )));
                }
                inputs.push(GeometryReprInput::SdkGeometry {
                    uuid: rec.uuid,
                    archive_version: rec.sdk_archive_version,
                    archive: primary,
                    archive_sha256: rec.primary_sha256,
                    expected_len: (rec.expected_primary_len != 0)
                        .then_some(rec.expected_primary_len),
                });
            }
            REPR_OCCT_MASTER => {
                if (rec.flags & !FLAG_HAS_DISPLAY_PROXY) != 0 {
                    return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                        INVALID,
                        Some(rec.uuid),
                        format!("OCCT_MASTER record has unknown flags for {uid_str}"),
                    )));
                }
                let has_proxy = (rec.flags & FLAG_HAS_DISPLAY_PROXY) != 0;
                if !has_proxy
                    && (!proxy_bytes.is_empty()
                        || rec.sdk_archive_version != 0
                        || rec.proxy_sha256 != [0u8; 32])
                {
                    return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                        INVALID,
                        Some(rec.uuid),
                        format!(
                            "OCCT_MASTER without HAS_DISPLAY_PROXY has non-zero proxy metadata for {uid_str}"
                        ),
                    )));
                }
                let key = String::from_utf8(key_bytes).map_err(|_| {
                    OpenRefusalErr::safe(GeometryRecordsError::new(
                        INVALID,
                        Some(rec.uuid),
                        format!("OCCT_MASTER key is not valid UTF-8 for {uid_str}"),
                    ))
                })?;
                let wrapper = String::from_utf8(wrapper_bytes).map_err(|_| {
                    OpenRefusalErr::safe(GeometryRecordsError::new(
                        INVALID,
                        Some(rec.uuid),
                        format!("OCCT_MASTER wrapper is not valid UTF-8 for {uid_str}"),
                    ))
                })?;
                let recipe = String::from_utf8(recipe_bytes).map_err(|_| {
                    OpenRefusalErr::safe(GeometryRecordsError::new(
                        INVALID,
                        Some(rec.uuid),
                        format!("OCCT_MASTER recipe is not valid UTF-8 for {uid_str}"),
                    ))
                })?;
                let display_proxy = if has_proxy {
                    Some(DisplayProxyInput {
                        archive_version: rec.sdk_archive_version,
                        archive: proxy_bytes,
                        sha256: rec.proxy_sha256,
                    })
                } else {
                    None
                };
                inputs.push(GeometryReprInput::OcctMaster {
                    uuid: rec.uuid,
                    master_uuid: rec.master_uuid,
                    generation: rec.generation,
                    read_generation: rec.read_generation,
                    expected_bintools_len: rec.expected_primary_len,
                    bintools: primary,
                    bintools_sha256: rec.primary_sha256,
                    key,
                    wrapper,
                    recipe,
                    display_proxy,
                });
            }
            other => {
                return Err(OpenRefusalErr::safe(GeometryRecordsError::new(
                    INVALID,
                    Some(rec.uuid),
                    format!("unsupported representation discriminator {other} for {uid_str}"),
                )));
            }
        }
    }

    Ok(inputs)
}

// ---------------------------------------------------------------- C ABI exports

#[no_mangle]
pub extern "C" fn narwhal_geometry_records_abi() -> u32 {
    ABI_VERSION
}

/// Validate, freeze, copy, and admit discriminated geometry records into a
/// Rust-owned immutable view. On success writes `*view_token` (nonzero) and
/// returns `OK` (0). On any refusal `*view_token` is untouched, zero partial
/// views or pages exist, and if `refusal` is non-null, valid, and disjoint from
/// all input spans, the refusal status, offending UUID, and UTF-8 message are
/// written to `*refusal`.
///
/// # Safety
/// `request`, `records[0..record_count]`, `filter_uuids[0..filter_count*16]`,
/// and every nonempty payload span must address initialized, readable memory
/// kept unchanged for the duration of this call. `view_token` addresses one
/// aligned writable `u64` disjoint from all inputs and `refusal`. Optional
/// `refusal` is null or addresses one aligned writable
/// `NarwhalGeometryRecordsRefusalV1` initialized with `abi_version = 1` and
/// `record_size = sizeof(...)`, disjoint from all inputs and `view_token`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_records_open_v1(
    request: *const NarwhalGeometryRecordsOpenRequestV1,
    view_token: *mut u64,
    refusal: *mut NarwhalGeometryRecordsRefusalV1,
) -> i32 {
    if request.is_null()
        || view_token.is_null()
        || !is_aligned(request)
        || !is_aligned_mut(view_token)
    {
        return INVALID;
    }
    let request_addr = request as usize;
    if ranges_overlap(
        view_token as usize,
        std::mem::size_of::<u64>(),
        request_addr,
        OPEN_REQUEST_SIZE as usize,
    ) {
        return INVALID;
    }
    if !validate_refusal_out(refusal, view_token, request_addr) {
        return INVALID;
    }

    // SAFETY: non-null, aligned; read header fields before reading whole struct.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != OPEN_REQUEST_SIZE {
        let err = GeometryRecordsError::new(
            INVALID,
            None,
            "invalid open request ABI version or record_size",
        );
        write_refusal(refusal, &err);
        return INVALID;
    }
    // SAFETY: non-null, aligned, and ABI/size validated.
    let req = unsafe { std::ptr::read(request) };

    let result = catch_unwind(AssertUnwindSafe(|| {
        let inputs = unsafe { convert_c_inputs(&req, view_token, refusal)? };
        open_view(&inputs, None).map_err(OpenRefusalErr::safe)
    }));

    match result {
        Ok(Ok(token)) => {
            // SAFETY: caller provided aligned, exclusive writable `view_token`.
            unsafe { *view_token = token };
            OK
        }
        Ok(Err(open_err)) => {
            if open_err.refusal_safe {
                write_refusal(refusal, &open_err.err);
            }
            open_err.err.status
        }
        Err(_) => PANIC,
    }
}

/// Write the next bounded immutable page into caller `output[0..capacity]`.
/// Page boundaries never split a record. `output` need not be initialized on
/// entry; on `OK`, only `output[0..info->bytes_written]` is written/initialized.
/// On refusal (including `BUFFER_TOO_SMALL`), `output`, `info`, and the
/// internal cursor remain untouched (only optional `*required_bytes` is written
/// on `BUFFER_TOO_SMALL`).
///
/// # Safety
/// `output` addresses `capacity` writable (possibly uninitialized) bytes (or
/// null when `capacity == 0`), `info` addresses one aligned writable
/// `NarwhalGeometryRecordsPageInfoV1` initialized with `abi_version = 1` and
/// `record_size = sizeof(...)`, and optional `required_bytes` is null or
/// addresses one aligned writable `u64`. All output pointers must be mutually
/// disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_records_next_v1(
    view_token: u64,
    max_records: u32,
    output: *mut u8,
    capacity: usize,
    info: *mut NarwhalGeometryRecordsPageInfoV1,
    required_bytes: *mut u64,
) -> i32 {
    if info.is_null() || !is_aligned_mut(info) {
        return INVALID;
    }
    if !mut_span_is_valid(output, capacity) {
        return INVALID;
    }
    if !required_bytes.is_null() && !is_aligned_mut(required_bytes) {
        return INVALID;
    }
    // SAFETY: non-null, aligned; inspect header fields before touching `*info`.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(info.cast::<u32>()),
            std::ptr::read_unaligned(info.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != PAGE_INFO_SIZE {
        return INVALID;
    }
    let out_addr = output as usize;
    let info_addr = info as usize;
    let info_len = PAGE_INFO_SIZE as usize;
    if ranges_overlap(out_addr, capacity, info_addr, info_len) {
        return INVALID;
    }
    if !required_bytes.is_null() {
        let req_addr = required_bytes as usize;
        let req_len = std::mem::size_of::<u64>();
        if ranges_overlap(out_addr, capacity, req_addr, req_len)
            || ranges_overlap(info_addr, info_len, req_addr, req_len)
        {
            return INVALID;
        }
    }

    let result = catch_unwind(AssertUnwindSafe(|| {
        let slice = if capacity == 0 {
            &mut []
        } else {
            // SAFETY: validated non-null, within `isize::MAX`, exclusive output;
            // `MaybeUninit<u8>` accepts uninitialized caller storage soundly.
            unsafe { std::slice::from_raw_parts_mut(output.cast::<MaybeUninit<u8>>(), capacity) }
        };
        next_page_uninit(view_token, max_records, slice)
    }));

    match result {
        Ok(Ok(page)) => {
            let out_info = NarwhalGeometryRecordsPageInfoV1 {
                abi_version: ABI_VERSION,
                record_size: PAGE_INFO_SIZE,
                records_written: page.records_written,
                remaining_records: page.remaining_records,
                bytes_written: page.bytes_written as u64,
                required_bytes: page.required_bytes as u64,
                cursor_before: page.cursor_before,
                cursor_after: page.cursor_after,
            };
            // SAFETY: exclusive, aligned, ABI-validated output pointer.
            unsafe { std::ptr::write(info, out_info) };
            if !required_bytes.is_null() {
                // SAFETY: exclusive, aligned output pointer.
                unsafe { *required_bytes = page.required_bytes as u64 };
            }
            OK
        }
        Ok(Err(err)) => {
            if err.status == BUFFER_TOO_SMALL && !required_bytes.is_null() {
                if let Some(req) = err.required_bytes {
                    // SAFETY: exclusive, aligned output pointer.
                    unsafe { *required_bytes = req as u64 };
                }
            }
            err.status
        }
        Err(_) => PANIC,
    }
}

/// Close and drain `view_token`. Rejects new acquisitions (`CANCELLED`), cancels
/// pending records, and frees owned payloads once all active leases drain.
/// Returns `BUSY` (9) if any lease is still active (caller must retain/retry).
#[no_mangle]
pub extern "C" fn narwhal_geometry_records_close_v1(view_token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| close_view(view_token))) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}
