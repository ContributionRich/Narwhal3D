// SPDX-License-Identifier: GPL-3.0-or-later

//! #688 A1 save IO: native exact-master staging manifest and pack coordinator tests.
//!
//! Expected values are derived from literal fixtures, independent SHA-256
//! computation (`sha2::Sha256`), an independent `read_v1` binary decoder, and
//! an independent `.narwhal` v1 container parser.

use narwhal_application_core::master_store::{
    ABSENT, GENERATION_MISMATCH, INVALID, LIMIT, OK, narwhal_master_store_clear_v1,
    narwhal_master_store_drop_v1, narwhal_master_store_put_v1, narwhal_master_store_set_recipe_v1,
};
use narwhal_application_core::save_staging_plan::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fs,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScratchDir(PathBuf);
impl ScratchDir {
    fn new(label: &str) -> Self {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-save-staging-test-{}-{label}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const UUID_A: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const UUID_A_STR: &str = "00000000-0000-0000-0000-000000000001";
const UUID_A_MEMBER: &str = "masters/00000000-0000-0000-0000-000000000001.brep";
const UUID_B: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const MASTER_BYTES_123: &[u8] = &[1, 2, 3];
const DOC_3DM_LITERAL: &[u8] = b"3D Geometry File Format       80\0narwhal-test-3dm";
const OCCT_VER: &[u8] = b"7.8.1";
const WRAPPER_SOLID: &[u8] = b"TopoDS_Solid";
const FACE_TYPES_PLANE6: &[u8] = br#"{"plane":6}"#;
const RECIPE_BOX: &[u8] = br#"{"kind":"box","x":1.0}"#;
const SENTINEL_U64: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

fn sha256_raw(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha256_raw(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn default_master<'a>(
    uuid: [u8; 16],
    bytes: &'a [u8],
    wrapper: &'a [u8],
    face_types: &'a [u8],
    recipe: Option<&'a [u8]>,
) -> SaveStagingMasterV1 {
    SaveStagingMasterV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<SaveStagingMasterV1>() as u32,
        object_uuid: uuid,
        flags: MASTER_FLAG_HAS_VOLUME,
        shape_enum: 2,
        airtight: 1,
        reserved: [0u8; 7],
        volume: 12.5,
        bounds: [0.0, 0.0, 0.0, 1.0, 2.0, 3.0],
        master_bytes: bytes.as_ptr(),
        master_len: bytes.len() as u64,
        wrapper_type: wrapper.as_ptr(),
        wrapper_len: wrapper.len() as u64,
        face_types_json: face_types.as_ptr(),
        face_types_len: face_types.len() as u64,
        recipe_json: recipe.map_or(null(), |r| r.as_ptr()),
        recipe_len: recipe.map_or(0, |r| r.len() as u64),
        store_key: null(),
        store_key_len: 0,
        store_generation: 0,
    }
}

fn default_stage(
    flags: u32,
    doc_bytes: &[u8],
    target: Option<&str>,
    staging_parent: Option<&str>,
    masters: &[SaveStagingMasterV1],
    validator_cb: ValidatorFn,
    validator_user_data: *mut c_void,
) -> SaveStagingStageV1 {
    SaveStagingStageV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<SaveStagingStageV1>() as u32,
        flags,
        bintools_format: 4,
        occt_version: OCCT_VER.as_ptr(),
        occt_version_len: OCCT_VER.len() as u64,
        document_3dm: doc_bytes.as_ptr(),
        document_3dm_len: doc_bytes.len() as u64,
        target_path: target.map_or(null(), |s| s.as_ptr()),
        target_path_len: target.map_or(0, |s| s.len() as u64),
        staging_parent: staging_parent.map_or(null(), |s| s.as_ptr()),
        staging_parent_len: staging_parent.map_or(0, |s| s.len() as u64),
        document_core_path: null(),
        document_core_path_len: 0,
        masters: if masters.is_empty() {
            null()
        } else {
            masters.as_ptr()
        },
        master_count: masters.len() as u64,
        master_byte_len: std::mem::size_of_val(masters) as u64,
        validator_cb,
        validator_user_data,
    }
}

fn status_template() -> SaveStagingStatusV1 {
    SaveStagingStatusV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<SaveStagingStatusV1>() as u32,
        state: 0,
        outcome_status: 0,
        closing: 0,
        abort_requested: 0,
        active_leases: 0,
        master_count: 0,
        exact_total_bytes: 0,
        manifest_bytes: 0,
        generation: 0,
    }
}

fn read_all(token: u64) -> Vec<u8> {
    // SAFETY: NULL/0 is the documented length-query contract.
    let required = unsafe { narwhal_save_staging_plan_read_v1(token, null_mut(), 0) };
    assert!(required > 0, "expected positive length, got {required}");
    let mut buf = vec![0u8; required as usize];
    // SAFETY: `buf` addresses `required` writable bytes.
    let got = unsafe { narwhal_save_staging_plan_read_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(got, required);
    buf
}

struct DecodedHeader {
    token: u64,
    schema: u32,
    bintools_format: u32,
    master_count: u64,
    exact_total_bytes: u64,
    document_3dm_len: u64,
    manifest_json_len: u64,
    document_3dm_sha256: [u8; 32],
    manifest_sha256: [u8; 32],
}

struct DecodedMaster {
    flags: u32,
    uuid: [u8; 16],
    shape_enum: i32,
    airtight: u8,
    master_byte_len: u64,
    volume: Option<f64>,
    sha256: [u8; 32],
    bounds: [f64; 6],
    member_path: Vec<u8>,
    wrapper: Vec<u8>,
    recipe: Option<Vec<u8>>,
}

/// Independent binary decoder using literal byte offsets from `narwhal_save_staging_plan.h`.
fn decode_read_payload(bytes: &[u8]) -> (DecodedHeader, Vec<u8>, Vec<DecodedMaster>) {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i32_at = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let f64_at = |at: usize| f64::from_bits(u64_at(at));

    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 120, "header record_size");
    let header = DecodedHeader {
        token: u64_at(8),
        schema: u32_at(16),
        bintools_format: u32_at(20),
        master_count: u64_at(24),
        exact_total_bytes: u64_at(32),
        document_3dm_len: u64_at(40),
        manifest_json_len: u64_at(48),
        document_3dm_sha256: bytes[56..88].try_into().unwrap(),
        manifest_sha256: bytes[88..120].try_into().unwrap(),
    };

    let mut at = 120usize;
    assert_eq!(u32_at(at), 1, "manifest abi_version");
    let manifest_rec_size = u32_at(at + 4) as usize;
    assert_eq!(u32_at(at + 8), 1, "manifest kind");
    assert_eq!(u32_at(at + 12), 0, "manifest reserved");
    assert_eq!(manifest_rec_size, 16 + header.manifest_json_len as usize);
    let manifest_bytes = bytes[at + 16..at + manifest_rec_size].to_vec();
    at += manifest_rec_size;

    let mut masters = Vec::new();
    for _ in 0..header.master_count {
        assert_eq!(u32_at(at), 1, "master abi_version");
        let rec_size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 2, "master kind");
        let flags = u32_at(at + 12);
        let uuid: [u8; 16] = bytes[at + 16..at + 32].try_into().unwrap();
        let shape_enum = i32_at(at + 32);
        let airtight = bytes[at + 36];
        assert_eq!(&bytes[at + 37..at + 40], &[0, 0, 0]);
        let master_byte_len = u64_at(at + 40);
        let member_len = u64_at(at + 48) as usize;
        let wrapper_len = u64_at(at + 56) as usize;
        let recipe_len = u64_at(at + 64) as usize;
        let volume_bits = u64_at(at + 72);
        let volume = if (flags & 1) != 0 {
            Some(f64::from_bits(volume_bits))
        } else {
            assert_eq!(volume_bits, 0);
            None
        };
        let sha256: [u8; 32] = bytes[at + 80..at + 112].try_into().unwrap();
        let bounds = [
            f64_at(at + 112),
            f64_at(at + 120),
            f64_at(at + 128),
            f64_at(at + 136),
            f64_at(at + 144),
            f64_at(at + 152),
        ];
        assert_eq!(
            rec_size,
            160 + member_len + wrapper_len + recipe_len,
            "master record_size"
        );
        let mut p = at + 160;
        let member_path = bytes[p..p + member_len].to_vec();
        p += member_len;
        let wrapper = bytes[p..p + wrapper_len].to_vec();
        p += wrapper_len;
        let recipe = if (flags & (1 << 4)) != 0 {
            Some(bytes[p..p + recipe_len].to_vec())
        } else {
            assert_eq!(recipe_len, 0);
            None
        };
        p += recipe_len;
        assert_eq!(p, at + rec_size);
        at += rec_size;
        masters.push(DecodedMaster {
            flags,
            uuid,
            shape_enum,
            airtight,
            master_byte_len,
            volume,
            sha256,
            bounds,
            member_path,
            wrapper,
            recipe,
        });
    }
    assert_eq!(at, bytes.len(), "records must consume entire read buffer");
    (header, manifest_bytes, masters)
}

/// Independent `.narwhal` v1 container parser (mirrors `native/document_core/README.md`).
fn parse_narwhal_container(path: &Path) -> BTreeMap<String, Vec<u8>> {
    let raw = fs::read(path).unwrap();
    assert!(raw.len() >= 32, "container shorter than 32-byte header");
    assert_eq!(&raw[0..8], b"NARWHAL\0", "container magic");
    let u32_at = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());

    assert_eq!(u32_at(8), 1, "container format version");
    let entry_count = u32_at(12) as usize;
    let table_size = u64_at(16) as usize;
    let payload_size = u64_at(24) as usize;
    let payload_start = 32 + table_size;
    assert_eq!(payload_start + payload_size, raw.len());

    let mut members = BTreeMap::new();
    let mut pos = 32usize;
    let mut prev_path: Option<String> = None;
    let mut expected_offset = payload_start;
    for _ in 0..entry_count {
        let path_len = u32_at(pos) as usize;
        pos += 4;
        let name = std::str::from_utf8(&raw[pos..pos + path_len])
            .unwrap()
            .to_owned();
        pos += path_len;
        if let Some(prev) = &prev_path {
            assert!(
                prev < &name,
                "entries must be strictly sorted: {prev} vs {name}"
            );
        }
        prev_path = Some(name.clone());
        let offset = u64_at(pos) as usize;
        pos += 8;
        let size = u64_at(pos) as usize;
        pos += 8;
        let digest: [u8; 32] = raw[pos..pos + 32].try_into().unwrap();
        pos += 32;
        assert_eq!(offset, expected_offset, "contiguous payload layout");
        expected_offset += size;
        let payload = raw[offset..offset + size].to_vec();
        assert_eq!(sha256_raw(&payload), digest, "member checksum for {name}");
        members.insert(name, payload);
    }
    assert_eq!(pos, payload_start);
    assert_eq!(expected_offset, raw.len());
    members
}

#[test]
fn literal_master_canonical_member_digest_and_packed_container_roundtrip() {
    let _serial = serial();
    assert_eq!(narwhal_save_staging_plan_abi(), 1);
    let scratch = ScratchDir::new("roundtrip");
    let target = scratch.path().join("project.narwhal");
    let stage_parent = scratch.path().join("stage_parent");
    fs::create_dir(&stage_parent).unwrap();

    let master = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        Some(RECIPE_BOX),
    );
    let masters_in = [master];
    let target_str = target.to_str().unwrap();
    let stage_parent_str = stage_parent.to_str().unwrap();
    let request = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(target_str),
        Some(stage_parent_str),
        &masters_in,
        None,
        null_mut(),
    );

    let mut token = SENTINEL_U64;
    // SAFETY: Valid aligned request and exclusive writable token output.
    let status = unsafe { narwhal_save_staging_plan_stage_v1(&request, &mut token) };
    assert_eq!(status, OK);
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL_U64);

    // Status reflects published state and exact totals.
    let mut st = status_template();
    // SAFETY: Live writable status struct.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_status_v1(token, &mut st) },
        OK
    );
    assert_eq!(st.state, STATE_PUBLISHED);
    assert_eq!(st.outcome_status, OK);
    assert_eq!(st.closing, 0);
    assert_eq!(st.abort_requested, 0);
    assert_eq!(st.active_leases, 0);
    assert_eq!(st.master_count, 1);
    assert_eq!(st.exact_total_bytes, 3);
    assert!(st.manifest_bytes > 0);
    assert!(st.generation >= 1);

    // Capacity semantics: short read leaves buffer untouched.
    let full = read_all(token);
    let mut short = vec![0xA5u8; full.len() - 1];
    // SAFETY: `short` addresses `full.len() - 1` writable bytes.
    let req_len =
        unsafe { narwhal_save_staging_plan_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(req_len as usize, full.len());
    assert!(
        short.iter().all(|b| *b == 0xA5),
        "short read touched output"
    );

    // Independent binary decode & SHA-256 verification.
    let expected_sha = sha256_raw(MASTER_BYTES_123);
    let expected_hex = sha256_hex(MASTER_BYTES_123);
    assert_eq!(
        expected_hex,
        "039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81"
    );
    let (hdr, manifest_bytes, masters) = decode_read_payload(&full);
    assert_eq!(hdr.token, token);
    assert_eq!(hdr.schema, 1);
    assert_eq!(hdr.bintools_format, 4);
    assert_eq!(hdr.master_count, 1);
    assert_eq!(hdr.exact_total_bytes, 3);
    assert_eq!(hdr.document_3dm_len, DOC_3DM_LITERAL.len() as u64);
    assert_eq!(hdr.document_3dm_sha256, sha256_raw(DOC_3DM_LITERAL));
    assert_eq!(hdr.manifest_sha256, sha256_raw(&manifest_bytes));
    assert_eq!(masters.len(), 1);
    assert_eq!(masters[0].uuid, UUID_A);
    assert_eq!(masters[0].member_path, UUID_A_MEMBER.as_bytes());
    assert_eq!(masters[0].sha256, expected_sha);
    assert_eq!(masters[0].master_byte_len, 3);
    assert_eq!(masters[0].wrapper, WRAPPER_SOLID);
    assert_eq!(masters[0].shape_enum, 2);
    assert_eq!(masters[0].airtight, 1);
    assert_eq!(masters[0].recipe.as_deref(), Some(RECIPE_BOX));
    assert_eq!(masters[0].volume, Some(12.5));
    assert_eq!(masters[0].bounds, [0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);

    // Independent manifest JSON verification.
    let manifest: Value = serde_json::from_slice(&manifest_bytes).unwrap();
    assert_eq!(manifest["format"], "Narwhal 3D Document");
    assert_eq!(manifest["schema"], 1);
    assert_eq!(manifest["summary_codec"], "schema1-v1");
    assert_eq!(manifest["document_member"], "document.3dm");
    assert_eq!(manifest["master_encoding"], "OCCT BinTools");
    assert_eq!(manifest["occt_version"], "7.8.1");
    assert_eq!(manifest["bintools_format"], 4);
    let rec = &manifest["masters"][0];
    assert_eq!(rec["object_id"], UUID_A_STR);
    assert_eq!(rec["member"], UUID_A_MEMBER);
    assert_eq!(rec["sha256"], expected_hex);
    assert_eq!(rec["wrapper_type"], "TopoDS_Solid");
    assert_eq!(rec["shape_enum"], 2);
    assert_eq!(rec["airtight"], true);
    assert_eq!(rec["volume"], 12.5);
    assert_eq!(rec["face_types"]["plane"], 6);

    // Independent `.narwhal` container verification.
    let members = parse_narwhal_container(&target);
    assert_eq!(members.len(), 3);
    assert_eq!(members.get("document.3dm").unwrap(), DOC_3DM_LITERAL);
    assert_eq!(members.get("manifest.json").unwrap(), &manifest_bytes);
    assert_eq!(members.get(UUID_A_MEMBER).unwrap(), MASTER_BYTES_123);

    // Staging directory cleaned up after publish.
    assert_eq!(fs::read_dir(&stage_parent).unwrap().count(), 0);

    // Abort on already-published plan refuses INVALID; release frees cleanly.
    assert_eq!(narwhal_save_staging_plan_abort_v1(token), INVALID);
    assert_eq!(narwhal_save_staging_plan_release_v1(token), OK);
    assert_eq!(narwhal_save_staging_plan_release_v1(token), ABSENT);
    // SAFETY: Released token query.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_read_v1(token, null_mut(), 0) },
        -(ABSENT as i64)
    );
    let mut st2 = status_template();
    // SAFETY: Released token status query.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_status_v1(token, &mut st2) },
        ABSENT
    );
}

#[test]
fn zero_masters_has_only_manifest_and_document_3dm() {
    let _serial = serial();
    let scratch = ScratchDir::new("zero-masters");
    let target = scratch.path().join("empty.narwhal");
    let request = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(target.to_str().unwrap()),
        None,
        &[],
        None,
        null_mut(),
    );
    let mut token = SENTINEL_U64;
    // SAFETY: Valid request and token output.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&request, &mut token) },
        OK
    );

    let members = parse_narwhal_container(&target);
    let keys: Vec<&String> = members.keys().collect();
    assert_eq!(keys, vec!["document.3dm", "manifest.json"]);
    let manifest: Value = serde_json::from_slice(members.get("manifest.json").unwrap()).unwrap();
    assert_eq!(manifest["schema"], 1);
    assert_eq!(manifest["masters"].as_array().unwrap().len(), 0);

    assert_eq!(narwhal_save_staging_plan_release_v1(token), OK);
}

#[test]
fn duplicate_nil_and_proxy_as_master_refuse_without_touching_target() {
    let _serial = serial();
    let scratch = ScratchDir::new("refusals");
    let target = scratch.path().join("keep.narwhal");
    fs::write(&target, b"KEEP").unwrap();
    let target_str = target.to_str().unwrap();

    // Duplicate UUID A.
    let m1 = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        None,
    );
    let m2 = default_master(UUID_A, &[4, 5, 6], WRAPPER_SOLID, FACE_TYPES_PLANE6, None);
    let dup_masters = [m1, m2];
    let dup_req = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(target_str),
        None,
        &dup_masters,
        None,
        null_mut(),
    );
    let mut token = SENTINEL_U64;
    // SAFETY: Valid request and token output.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&dup_req, &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL_U64);
    assert_eq!(fs::read(&target).unwrap(), b"KEEP");

    // Nil UUID.
    let nil_m = default_master(
        [0u8; 16],
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        None,
    );
    let nil_masters = [nil_m];
    let nil_req = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(target_str),
        None,
        &nil_masters,
        None,
        null_mut(),
    );
    // SAFETY: Valid request and token output.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&nil_req, &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL_U64);
    assert_eq!(fs::read(&target).unwrap(), b"KEEP");

    // Proxy-only flag set (never stage proxy as master).
    let mut proxy_m = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        None,
    );
    proxy_m.flags |= MASTER_FLAG_PROXY_ONLY;
    let proxy_masters = [proxy_m];
    let proxy_req = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(target_str),
        None,
        &proxy_masters,
        None,
        null_mut(),
    );
    // SAFETY: Valid request and token output.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&proxy_req, &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL_U64);
    assert_eq!(fs::read(&target).unwrap(), b"KEEP");
}

struct FailValidatorCtx {
    called: AtomicBool,
    staged_files_ok: AtomicBool,
}

unsafe extern "C" fn failing_validator_cb(
    staging_dir_utf8: *const u8,
    staging_dir_len: usize,
    user_data: *mut c_void,
) -> i32 {
    let dir_ok = std::str::from_utf8(unsafe {
        // SAFETY: Producer guarantees valid UTF-8 staging dir slice for the callback.
        std::slice::from_raw_parts(staging_dir_utf8, staging_dir_len)
    })
    .ok()
    .is_some_and(|dir_str| {
        let dir = Path::new(dir_str);
        dir.join("document.3dm").is_file()
            && dir.join("manifest.json").is_file()
            && dir.join(UUID_A_MEMBER).is_file()
    });
    if !user_data.is_null() {
        // SAFETY: Caller passed `&FailValidatorCtx`.
        let ctx = unsafe { &*(user_data as *const FailValidatorCtx) };
        ctx.staged_files_ok.store(dir_ok, Ordering::SeqCst);
        ctx.called.store(true, Ordering::SeqCst);
    }
    -1
}

#[test]
fn failed_exact_validation_leaves_keep_target_and_cleans_stage() {
    let _serial = serial();
    let scratch = ScratchDir::new("validation-fail");
    let target = scratch.path().join("existing.narwhal");
    let stage_parent = scratch.path().join("staging");
    fs::create_dir(&stage_parent).unwrap();
    fs::write(&target, b"KEEP").unwrap();

    let ctx = FailValidatorCtx {
        called: AtomicBool::new(false),
        staged_files_ok: AtomicBool::new(false),
    };
    let master = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        Some(RECIPE_BOX),
    );
    let masters_in = [master];
    let request = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(target.to_str().unwrap()),
        Some(stage_parent.to_str().unwrap()),
        &masters_in,
        Some(failing_validator_cb),
        (&ctx as *const FailValidatorCtx) as *mut c_void,
    );

    let mut token = SENTINEL_U64;
    // SAFETY: Valid request and token output.
    let status = unsafe { narwhal_save_staging_plan_stage_v1(&request, &mut token) };
    assert!(
        ctx.called.load(Ordering::SeqCst),
        "validator callback must execute"
    );
    assert!(
        ctx.staged_files_ok.load(Ordering::SeqCst),
        "staged files must exist on disk during validation"
    );
    assert_eq!(status, VALIDATION_FAILED);
    assert_eq!(
        token, SENTINEL_U64,
        "failed validation must not publish a token"
    );
    assert_eq!(
        fs::read(&target).unwrap(),
        b"KEEP",
        "failed exact validation must leave target untouched"
    );
    assert_eq!(
        fs::read_dir(&stage_parent).unwrap().count(),
        0,
        "staging directory must be cleaned up on validation failure"
    );
}

#[test]
fn later_edits_and_store_mutations_cannot_change_frozen_plan() {
    let _serial = serial();
    assert_eq!(narwhal_master_store_clear_v1(), OK);

    // Populate master_store with key "m-stage".
    let (mut gen_store, mut store_sha) = (0u64, [0u8; 32]);
    // SAFETY: Valid live buffers.
    assert_eq!(
        unsafe {
            narwhal_master_store_put_v1(
                b"m-stage".as_ptr(),
                7,
                MASTER_BYTES_123.as_ptr(),
                MASTER_BYTES_123.len(),
                WRAPPER_SOLID.as_ptr(),
                WRAPPER_SOLID.len(),
                &mut gen_store,
                store_sha.as_mut_ptr(),
            )
        },
        OK
    );
    assert_eq!(store_sha, sha256_raw(MASTER_BYTES_123));
    let store_sha_hex = sha256_hex(MASTER_BYTES_123);
    let initial_recipe = format!(
        r#"{{"kind":"native_master_ref","encoding":"OCCT BinTools","sha256":"{store_sha_hex}"}}"#
    )
    .into_bytes();
    // SAFETY: Valid live buffers.
    assert_eq!(
        unsafe {
            narwhal_master_store_set_recipe_v1(
                b"m-stage".as_ptr(),
                7,
                gen_store,
                initial_recipe.as_ptr(),
                initial_recipe.len(),
            )
        },
        OK
    );

    // Mutable caller buffers for second master B.
    let mut doc_buf = DOC_3DM_LITERAL.to_vec();
    let mut b_bytes = vec![9u8, 8, 7, 6];
    let mut b_recipe = br#"{"step":2}"#.to_vec();

    let mut m_store = default_master(UUID_A, &[], &[], FACE_TYPES_PLANE6, None);
    m_store.flags = MASTER_FLAG_HAS_VOLUME | MASTER_FLAG_USE_STORE | MASTER_FLAG_RECIPE_REF;
    m_store.master_bytes = null();
    m_store.master_len = 0;
    m_store.wrapper_type = null();
    m_store.wrapper_len = 0;
    m_store.store_key = b"m-stage".as_ptr();
    m_store.store_key_len = 7;
    m_store.store_generation = gen_store;

    let m_direct = default_master(
        UUID_B,
        &b_bytes,
        b"TopoDS_Shell",
        br#"{"cylinder":1}"#,
        Some(&b_recipe),
    );
    let mut m_direct = m_direct;
    m_direct.flags = 0;
    m_direct.airtight = 0;
    m_direct.volume = 0.0;
    m_direct.shape_enum = 3;

    let masters = [m_store, m_direct];
    let request = default_stage(0, &doc_buf, None, None, &masters, None, null_mut());
    let mut token = SENTINEL_U64;
    // SAFETY: Valid request and token output.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&request, &mut token) },
        OK
    );
    let baseline = read_all(token);

    // Mutate caller buffers and master_store after staging.
    doc_buf.fill(0xFF);
    b_bytes.fill(0xAA);
    b_recipe.copy_from_slice(br#"{"step":9}"#);
    // SAFETY: Valid live buffers.
    assert_eq!(
        unsafe {
            narwhal_master_store_set_recipe_v1(
                b"m-stage".as_ptr(),
                7,
                gen_store,
                br#"{"step":999}"#.as_ptr(),
                12,
            )
        },
        OK
    );
    // SAFETY: Valid live buffers.
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(b"m-stage".as_ptr(), 7, gen_store) },
        OK
    );

    let after = read_all(token);
    assert_eq!(after, baseline, "later edits mutated frozen plan");
    let (hdr, _manifest, decoded) = decode_read_payload(&after);
    assert_eq!(hdr.schema, 2, "recipe ref sets schema 2");
    assert_eq!(decoded[0].sha256, sha256_raw(MASTER_BYTES_123));
    assert_eq!(
        decoded[0].recipe.as_deref(),
        Some(initial_recipe.as_slice())
    );
    assert_eq!(
        decoded[0].flags & READ_FLAG_RECIPE_REF,
        READ_FLAG_RECIPE_REF
    );
    assert_eq!(decoded[1].sha256, sha256_raw(&[9u8, 8, 7, 6]));
    assert_eq!(decoded[1].volume, None);

    // Verify store lookup errors (generation mismatch, absent key).
    let mut bad_gen = default_master(UUID_A, &[], &[], FACE_TYPES_PLANE6, None);
    bad_gen.flags = MASTER_FLAG_HAS_VOLUME | MASTER_FLAG_USE_STORE;
    bad_gen.master_bytes = null();
    bad_gen.master_len = 0;
    bad_gen.wrapper_type = null();
    bad_gen.wrapper_len = 0;
    bad_gen.store_key = b"absent-key".as_ptr();
    bad_gen.store_key_len = 10;
    bad_gen.store_generation = 0;
    let bad_gen_masters = [bad_gen];
    let bad_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &bad_gen_masters,
        None,
        null_mut(),
    );
    let mut tok2 = SENTINEL_U64;
    // SAFETY: Valid request.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_req, &mut tok2) },
        ABSENT
    );

    // Put a fresh key and test generation mismatch.
    let (mut g2, mut s2) = (0u64, [0u8; 32]);
    // SAFETY: Valid live buffers.
    assert_eq!(
        unsafe {
            narwhal_master_store_put_v1(
                b"m-gen".as_ptr(),
                5,
                MASTER_BYTES_123.as_ptr(),
                3,
                WRAPPER_SOLID.as_ptr(),
                WRAPPER_SOLID.len(),
                &mut g2,
                s2.as_mut_ptr(),
            )
        },
        OK
    );
    let mut mismatch = default_master(UUID_A, &[], &[], FACE_TYPES_PLANE6, None);
    mismatch.flags = MASTER_FLAG_HAS_VOLUME | MASTER_FLAG_USE_STORE;
    mismatch.master_bytes = null();
    mismatch.master_len = 0;
    mismatch.wrapper_type = null();
    mismatch.wrapper_len = 0;
    mismatch.store_key = b"m-gen".as_ptr();
    mismatch.store_key_len = 5;
    mismatch.store_generation = g2 + 1;
    let mismatch_masters = [mismatch];
    let mismatch_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &mismatch_masters,
        None,
        null_mut(),
    );
    // SAFETY: Valid request.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&mismatch_req, &mut tok2) },
        GENERATION_MISMATCH
    );
    assert_eq!(tok2, SENTINEL_U64);

    assert_eq!(narwhal_save_staging_plan_release_v1(token), OK);
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[repr(align(8))]
struct AlignedBuf([u8; 256]);

#[test]
fn malformed_abi_alignment_aliasing_and_limits_refuse_before_writes() {
    let _serial = serial();
    let scratch = ScratchDir::new("malformed");
    let master = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        Some(RECIPE_BOX),
    );
    let master_arr = [master];
    let valid_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &master_arr,
        None,
        null_mut(),
    );

    // Null pointers.
    let mut token = SENTINEL_U64;
    // SAFETY: Documented null checks.
    unsafe {
        assert_eq!(
            narwhal_save_staging_plan_stage_v1(null(), &mut token),
            INVALID
        );
        assert_eq!(token, SENTINEL_U64);
        assert_eq!(
            narwhal_save_staging_plan_stage_v1(&valid_req, null_mut()),
            INVALID
        );
        assert_eq!(narwhal_save_staging_plan_status_v1(1, null_mut()), INVALID);
        assert_eq!(
            narwhal_save_staging_plan_read_v1(1, null_mut(), 8),
            -(INVALID as i64)
        );
        assert_eq!(
            narwhal_save_staging_plan_read_v1(0, null_mut(), 0),
            -(ABSENT as i64)
        );
    }

    // Wrong ABI version and record_size on stage_v1 and status_v1.
    let mut bad_abi = default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut());
    bad_abi.abi_version = 2;
    // SAFETY: Valid pointers.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_abi, &mut token) },
        INVALID
    );
    bad_abi.abi_version = 1;
    bad_abi.record_size -= 4;
    // SAFETY: Valid pointers.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_abi, &mut token) },
        INVALID
    );

    let mut bad_st = status_template();
    bad_st.abi_version = 9;
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_status_v1(1, &mut bad_st) },
        INVALID
    );
    bad_st.abi_version = 1;
    bad_st.record_size = 8;
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_status_v1(1, &mut bad_st) },
        INVALID
    );

    // Misaligned request and token pointers.
    let mut unaligned_req = AlignedBuf([0u8; 256]);
    // SAFETY: Copy valid struct at unaligned offset 1.
    unsafe {
        std::ptr::write_unaligned(
            unaligned_req
                .0
                .as_mut_ptr()
                .add(1)
                .cast::<SaveStagingStageV1>(),
            default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut()),
        );
        assert_eq!(
            narwhal_save_staging_plan_stage_v1(
                unaligned_req.0.as_ptr().add(1).cast::<SaveStagingStageV1>(),
                &mut token,
            ),
            INVALID
        );
    }
    let mut unaligned_tok = AlignedBuf([0u8; 256]);
    // SAFETY: Write sentinel at offset 1, verify unaligned write never occurs.
    unsafe {
        std::ptr::copy_nonoverlapping(
            SENTINEL_U64.to_le_bytes().as_ptr(),
            unaligned_tok.0.as_mut_ptr().add(1),
            8,
        );
        assert_eq!(
            narwhal_save_staging_plan_stage_v1(
                &valid_req,
                unaligned_tok.0.as_mut_ptr().add(1).cast::<u64>()
            ),
            INVALID
        );
        assert_eq!(
            std::ptr::read_unaligned(unaligned_tok.0.as_ptr().add(1).cast::<u64>()),
            SENTINEL_U64
        );
    }

    // Aliasing: token overlapping request struct and overlapping document_3dm buffer.
    let mut aliased_req = default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut());
    let aliased_tok = (&mut aliased_req as *mut SaveStagingStageV1).cast::<u64>();
    // SAFETY: Both aligned; aliasing must be refused without mutation.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&aliased_req, aliased_tok) },
        INVALID
    );
    assert_eq!(aliased_req.abi_version, 1);

    let mut aliased_doc = [0x41u64, 0x42, 0x43, 0x44];
    let aliased_doc_req = default_stage(
        0,
        // SAFETY: Valid slice of 32 bytes.
        unsafe { std::slice::from_raw_parts(aliased_doc.as_ptr().cast(), 32) },
        None,
        None,
        &[],
        None,
        null_mut(),
    );
    // SAFETY: Token aliases document_3dm span; must refuse without writing.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&aliased_doc_req, aliased_doc.as_mut_ptr()) },
        INVALID
    );
    assert_eq!(aliased_doc, [0x41u64, 0x42, 0x43, 0x44]);

    // Count overflow, byte_len mismatch, wrapping span.
    let mut overflow_req = default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut());
    overflow_req.master_count = u64::MAX / std::mem::size_of::<SaveStagingMasterV1>() as u64 + 1;
    // SAFETY: Overflow rejected before dereference.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&overflow_req, &mut token) },
        LIMIT
    );

    let mut bad_len_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &master_arr,
        None,
        null_mut(),
    );
    bad_len_req.master_byte_len = 1;
    // SAFETY: Length mismatch rejected before dereference.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_len_req, &mut token) },
        INVALID
    );

    let mut wrap_req = default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut());
    wrap_req.document_3dm = usize::MAX as *const u8;
    wrap_req.document_3dm_len = 16;
    // SAFETY: Wrapping span rejected before dereference.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&wrap_req, &mut token) },
        INVALID
    );

    // Invalid UTF-8, NUL, non-finite bounds/volume, unknown wrapper, invalid bintools, non-existent parent.
    let mut bad_utf8 = default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut());
    bad_utf8.occt_version = [0xFFu8, 0xFE].as_ptr();
    bad_utf8.occt_version_len = 2;
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_utf8, &mut token) },
        INVALID
    );

    let mut bad_fmt = default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut());
    bad_fmt.bintools_format = 99;
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_fmt, &mut token) },
        INVALID
    );

    let mut bad_bounds = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        None,
    );
    bad_bounds.bounds[3] = f64::NAN;
    let bad_bounds_arr = [bad_bounds];
    let bad_bounds_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &bad_bounds_arr,
        None,
        null_mut(),
    );
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_bounds_req, &mut token) },
        INVALID
    );

    let bad_wrapper = default_master(UUID_A, MASTER_BYTES_123, b"Mesh", FACE_TYPES_PLANE6, None);
    let bad_wrapper_arr = [bad_wrapper];
    let bad_wrapper_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &bad_wrapper_arr,
        None,
        null_mut(),
    );
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_wrapper_req, &mut token) },
        INVALID
    );

    let bad_recipe = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        Some(b"[1,2,3]"),
    );
    let bad_recipe_arr = [bad_recipe];
    let bad_recipe_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &bad_recipe_arr,
        None,
        null_mut(),
    );
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_recipe_req, &mut token) },
        INVALID
    );

    // Mismatched `native_master_ref` SHA-256 with MASTER_FLAG_RECIPE_REF must refuse.
    let mismatched_ref_recipe =
        br#"{"kind":"native_master_ref","encoding":"OCCT BinTools","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}"#;
    let mut bad_ref = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        Some(mismatched_ref_recipe),
    );
    bad_ref.flags |= MASTER_FLAG_RECIPE_REF;
    let bad_ref_arr = [bad_ref];
    let bad_ref_req = default_stage(
        0,
        DOC_3DM_LITERAL,
        None,
        None,
        &bad_ref_arr,
        None,
        null_mut(),
    );
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&bad_ref_req, &mut token) },
        INVALID
    );

    // MASTER_FLAG_RECIPE_REF without a recipe or with a non-ref recipe must refuse.
    for recipe in [None, Some(br#"{"step":1}"#.as_slice())] {
        let mut missing_ref = default_master(
            UUID_A,
            MASTER_BYTES_123,
            WRAPPER_SOLID,
            FACE_TYPES_PLANE6,
            recipe,
        );
        missing_ref.flags |= MASTER_FLAG_RECIPE_REF;
        let missing_ref_arr = [missing_ref];
        let missing_ref_req = default_stage(
            0,
            DOC_3DM_LITERAL,
            None,
            None,
            &missing_ref_arr,
            None,
            null_mut(),
        );
        // SAFETY: Valid pointer.
        assert_eq!(
            unsafe { narwhal_save_staging_plan_stage_v1(&missing_ref_req, &mut token) },
            INVALID
        );
    }

    // 9999 masters for EXECUTE exceeds the 10,000 container entry limit once root files are counted.
    let mut over_container_req = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some("out.narwhal"),
        None,
        &[],
        None,
        null_mut(),
    );
    over_container_req.master_count = 9999;
    over_container_req.master_byte_len = 9999 * std::mem::size_of::<SaveStagingMasterV1>() as u64;
    // SAFETY: Rejected at count check before dereferencing `masters`.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&over_container_req, &mut token) },
        LIMIT
    );

    let missing_parent = scratch.path().join("no_such_dir").join("out.narwhal");
    let missing_req = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(missing_parent.to_str().unwrap()),
        None,
        &[],
        None,
        null_mut(),
    );
    // SAFETY: Valid pointer.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&missing_req, &mut token) },
        INVALID
    );
}

struct AsyncSync {
    entered: Mutex<bool>,
    entered_cv: Condvar,
    proceed: Mutex<bool>,
    proceed_cv: Condvar,
    token: AtomicU64,
    callback_status_ok: AtomicBool,
    callback_read_ok: AtomicBool,
}

unsafe extern "C" fn blocking_validator_cb(
    staging_dir_utf8: *const u8,
    staging_dir_len: usize,
    user_data: *mut c_void,
) -> i32 {
    let _ = (staging_dir_utf8, staging_dir_len);
    // SAFETY: Test passes `Arc::into_raw` / `&AsyncSync` kept alive until drain finishes.
    let ctx = unsafe { &*(user_data as *const AsyncSync) };
    {
        let mut entered = ctx.entered.lock().unwrap();
        *entered = true;
        ctx.entered_cv.notify_all();
    }
    // Wait until main thread observes token, calls release (gets BUSY), then releases gate.
    let mut guard = ctx.proceed.lock().unwrap();
    while !*guard {
        guard = ctx.proceed_cv.wait(guard).unwrap();
    }
    // Prove NO Rust locks are held during host callback: status_v1 and read_v1 succeed here!
    let tok = ctx.token.load(Ordering::SeqCst);
    if tok != 0 {
        let mut st = status_template();
        // SAFETY: Valid status struct.
        let rc = unsafe { narwhal_save_staging_plan_status_v1(tok, &mut st) };
        // SAFETY: NULL/0 query.
        let len = unsafe { narwhal_save_staging_plan_read_v1(tok, null_mut(), 0) };
        ctx.callback_status_ok.store(rc == OK, Ordering::SeqCst);
        ctx.callback_read_ok.store(len > 0, Ordering::SeqCst);
    }
    OK
}

struct AsyncCleanupGuard {
    sync: Arc<AsyncSync>,
    token: u64,
}

impl Drop for AsyncCleanupGuard {
    fn drop(&mut self) {
        if let Ok(mut proceed) = self.sync.proceed.lock() {
            *proceed = true;
            self.sync.proceed_cv.notify_all();
        }
        if self.token != 0 && self.token != SENTINEL_U64 {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut drained = false;
            while Instant::now() < deadline {
                let rc = narwhal_save_staging_plan_release_v1(self.token);
                if rc != BUSY {
                    drained = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if !drained {
                // Keep `AsyncSync` alive if the worker thread has not drained by timeout.
                std::mem::forget(self.sync.clone());
            }
        }
    }
}

#[test]
fn async_lifecycle_busy_drain_abort_and_no_locks_during_callback() {
    let _serial = serial();
    let scratch = ScratchDir::new("async-busy");
    let target = scratch.path().join("async.narwhal");
    let stage_parent = scratch.path().join("stage_parent");
    fs::create_dir(&stage_parent).unwrap();
    fs::write(&target, b"KEEP").unwrap();

    let sync = Arc::new(AsyncSync {
        entered: Mutex::new(false),
        entered_cv: Condvar::new(),
        proceed: Mutex::new(false),
        proceed_cv: Condvar::new(),
        token: AtomicU64::new(0),
        callback_status_ok: AtomicBool::new(false),
        callback_read_ok: AtomicBool::new(false),
    });

    let master = default_master(
        UUID_A,
        MASTER_BYTES_123,
        WRAPPER_SOLID,
        FACE_TYPES_PLANE6,
        Some(RECIPE_BOX),
    );
    let masters_in = [master];
    let request = default_stage(
        STAGE_FLAG_EXECUTE | STAGE_FLAG_ASYNC,
        DOC_3DM_LITERAL,
        Some(target.to_str().unwrap()),
        Some(stage_parent.to_str().unwrap()),
        &masters_in,
        Some(blocking_validator_cb),
        Arc::as_ptr(&sync) as *mut c_void,
    );

    let mut token = SENTINEL_U64;
    // SAFETY: Valid request; `cleanup_guard` keeps `sync` alive and drains on any failure path.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&request, &mut token) },
        OK
    );
    sync.token.store(token, Ordering::SeqCst);
    let _cleanup_guard = AsyncCleanupGuard {
        sync: sync.clone(),
        token,
    };

    // Bounded wait for worker to enter validation callback.
    {
        let mut entered = sync.entered.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !*entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let mut st_diag = status_template();
                // SAFETY: Valid status struct.
                let st_rc = unsafe { narwhal_save_staging_plan_status_v1(token, &mut st_diag) };
                panic!(
                    "timed out waiting for validator callback (status_rc={st_rc}, state={}, outcome={})",
                    st_diag.state, st_diag.outcome_status
                );
            }
            let (next, _) = sync.entered_cv.wait_timeout(entered, remaining).unwrap();
            entered = next;
        }
    }

    // While callback is active, release_v1 MUST return BUSY and retain the token.
    let mut st = status_template();
    // SAFETY: Live status struct.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_status_v1(token, &mut st) },
        OK
    );
    assert_eq!(st.state, STATE_VALIDATING);
    assert_eq!(st.active_leases, 1);
    assert_eq!(st.closing, 0);

    assert_eq!(
        narwhal_save_staging_plan_release_v1(token),
        BUSY,
        "release while lease active must return BUSY"
    );

    // Token is retained (NOT freed) and marked closing + abort_requested.
    let mut st_after_busy = status_template();
    // SAFETY: Live status struct.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_status_v1(token, &mut st_after_busy) },
        OK
    );
    assert_eq!(st_after_busy.closing, 1);
    assert_eq!(st_after_busy.abort_requested, 1);
    assert_eq!(st_after_busy.active_leases, 1);

    // Unblock callback; worker sees abort_requested and skips pack.
    {
        let mut proceed = sync.proceed.lock().unwrap();
        *proceed = true;
        sync.proceed_cv.notify_all();
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let rc = narwhal_save_staging_plan_release_v1(token);
        if rc == OK {
            break;
        }
        assert_eq!(rc, BUSY);
        assert!(Instant::now() < deadline, "worker lease failed to drain");
        std::thread::sleep(Duration::from_millis(5));
    }

    assert!(sync.callback_status_ok.load(Ordering::SeqCst));
    assert!(sync.callback_read_ok.load(Ordering::SeqCst));
    assert_eq!(
        fs::read(&target).unwrap(),
        b"KEEP",
        "aborted/closing async save must never overwrite target"
    );
    assert_eq!(fs::read_dir(&stage_parent).unwrap().count(), 0);
    assert_eq!(narwhal_save_staging_plan_release_v1(token), ABSENT);
}

#[test]
fn missing_document_core_fails_pack_and_keeps_target() {
    let _serial = serial();
    let scratch = ScratchDir::new("bad-doc-core");
    let target = scratch.path().join("keep.narwhal");
    let stage_parent = scratch.path().join("staging");
    fs::create_dir(&stage_parent).unwrap();
    fs::write(&target, b"KEEP").unwrap();

    let missing_exe = scratch.path().join("no-such-document-core.exe");
    let exe_str = missing_exe.to_str().unwrap();
    let mut request = default_stage(
        STAGE_FLAG_EXECUTE,
        DOC_3DM_LITERAL,
        Some(target.to_str().unwrap()),
        Some(stage_parent.to_str().unwrap()),
        &[],
        None,
        null_mut(),
    );
    request.document_core_path = exe_str.as_ptr();
    request.document_core_path_len = exe_str.len() as u64;

    let mut token = SENTINEL_U64;
    // SAFETY: Valid request and token output.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&request, &mut token) },
        PACK_FAILED
    );
    assert_eq!(token, SENTINEL_U64);
    assert_eq!(fs::read(&target).unwrap(), b"KEEP");
    assert_eq!(fs::read_dir(&stage_parent).unwrap().count(), 0);
}

#[test]
fn abort_transitions_staged_plan_and_unknown_tokens_return_absent() {
    let _serial = serial();
    assert_eq!(narwhal_save_staging_plan_abort_v1(0), ABSENT);
    assert_eq!(narwhal_save_staging_plan_abort_v1(999_999), ABSENT);
    assert_eq!(narwhal_save_staging_plan_release_v1(0), ABSENT);

    let request = default_stage(0, DOC_3DM_LITERAL, None, None, &[], None, null_mut());
    let mut token = SENTINEL_U64;
    // SAFETY: Valid request and token output.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_stage_v1(&request, &mut token) },
        OK
    );
    assert_eq!(narwhal_save_staging_plan_abort_v1(token), OK);
    let mut st = status_template();
    // SAFETY: Live status struct.
    assert_eq!(
        unsafe { narwhal_save_staging_plan_status_v1(token, &mut st) },
        OK
    );
    assert_eq!(st.state, STATE_ABORTED);
    assert_eq!(st.outcome_status, ABORTED);
    assert_eq!(st.abort_requested, 1);
    assert_eq!(narwhal_save_staging_plan_release_v1(token), OK);
    assert_eq!(narwhal_save_staging_plan_abort_v1(token), ABSENT);
}
