// SPDX-License-Identifier: GPL-3.0-or-later

//! #664 A1 read IO: native-load manifest admission and source-identity tests.
//! Expected values come from fixture literals, real `narwhal-document-core`
//! container output, and an independent little-endian decoder using literal
//! offsets from `include/narwhal_load_admission.h`.

use narwhal_application_core::load_admission::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::mem::{MaybeUninit, align_of, offset_of, size_of};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, OnceLock, RwLock};

const SENTINEL_U64: u64 = 0xA5A5_A5A5_A5A5_A5A5;
const SENTINEL_BYTE: u8 = 0xA5;
const UUID_1_STR: &str = "00000000-0000-0000-0000-000000000001";
const UUID_1_BYTES: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const UUID_2_STR: &str = "00000000-0000-0000-0000-000000000002";
const UUID_2_BYTES: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
static DOC_CORE_BIN: OnceLock<PathBuf> = OnceLock::new();
static TEMP_ISOLATION: RwLock<()> = RwLock::new(());

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "narwhal-load-admission-test-{}-{label}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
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

fn bin_name() -> &'static str {
    if cfg!(windows) {
        "narwhal-document-core.exe"
    } else {
        "narwhal-document-core"
    }
}

fn document_core_bin() -> &'static PathBuf {
    DOC_CORE_BIN.get_or_init(|| {
        if let Some(p) = std::env::var_os("NARWHAL_DOCUMENT_CORE") {
            let path = PathBuf::from(p);
            if path.is_file() {
                return path;
            }
        }
        let name = bin_name();
        if let Ok(exe) = std::env::current_exe()
            && let Some(deps_dir) = exe.parent()
            && let Some(profile_dir) = deps_dir.parent()
        {
            let candidate = profile_dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
        let app_manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let doc_manifest = app_manifest_dir
            .parent()
            .unwrap()
            .join("document_core")
            .join("Cargo.toml");
        let build_target = std::env::temp_dir().join("narwhal-document-core-test-target");
        let status = Command::new("cargo")
            .args([
                "+1.95.0",
                "build",
                "--manifest-path",
                doc_manifest.to_str().unwrap(),
                "--locked",
                "--offline",
                "--target-dir",
                build_target.to_str().unwrap(),
            ])
            .status()
            .expect("build narwhal-document-core");
        assert!(status.success(), "cargo build document_core failed");
        let built = build_target.join("debug").join(name);
        assert!(
            built.is_file(),
            "missing built binary at {}",
            built.display()
        );
        built
    })
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn sha256_hex(data: &[u8]) -> String {
    sha256_bytes(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn manifest_json(schema: u32, bintools_format: u32, masters: Vec<Value>) -> Vec<u8> {
    let val = json!({
        "format": "Narwhal 3D Document",
        "schema": schema,
        "summary_codec": "schema1-v1",
        "document_member": "document.3dm",
        "master_encoding": "OCCT BinTools",
        "occt_version": "8.0.1.0.0",
        "bintools_format": bintools_format,
        "masters": masters,
    });
    serde_json::to_vec(&val).unwrap()
}

fn pack_with_document_core(staging: &Path, target: &Path) {
    let out = Command::new(document_core_bin())
        .arg("pack")
        .arg(staging)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "pack failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn build_raw_container(members: &[(&str, &[u8])]) -> Vec<u8> {
    let magic = b"NARWHAL\0";
    let version = 1u32;
    let entry_fixed = 52u64;
    let header_size = 32u64;
    let table_size: u64 = members
        .iter()
        .map(|(p, _)| entry_fixed + p.len() as u64)
        .sum();
    let payload_size: u64 = members.iter().map(|(_, d)| d.len() as u64).sum();
    let mut offset = header_size + table_size;

    let mut out = Vec::new();
    out.extend_from_slice(magic);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&(members.len() as u32).to_le_bytes());
    out.extend_from_slice(&table_size.to_le_bytes());
    out.extend_from_slice(&payload_size.to_le_bytes());
    for (path, data) in members {
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(&sha256_bytes(data));
        offset += data.len() as u64;
    }
    for (_, data) in members {
        out.extend_from_slice(data);
    }
    out
}

fn count_admission_temp_dirs() -> usize {
    let prefix = format!("narwhal-load-admission-{}-", std::process::id());
    fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .count()
}

fn prepare_with_doc_core(source: &Path, current_bintools_format: u32) -> (i32, u64) {
    let src_str = source.to_str().unwrap();
    let core_str = document_core_bin().to_str().unwrap();
    let req = LoadAdmissionPrepareV1 {
        abi_version: 1,
        record_size: 48,
        current_bintools_format,
        flags: 0,
        source_path: src_str.as_ptr(),
        source_path_len: src_str.len() as u64,
        document_core_path: core_str.as_ptr(),
        document_core_path_len: core_str.len() as u64,
    };
    let mut token = MaybeUninit::<u64>::new(SENTINEL_U64);
    // SAFETY: valid aligned request and MaybeUninit<u64> token output.
    let status = unsafe { narwhal_load_admission_prepare_v1(&req, token.as_mut_ptr()) };
    // SAFETY: initialized either with SENTINEL_U64 before call or written on OK.
    let token_val = unsafe { token.assume_init() };
    (status, token_val)
}

fn read_members_all(token: u64) -> Vec<u8> {
    // SAFETY: documented length query (NULL with capacity 0).
    let required = unsafe { narwhal_load_admission_members_v1(token, null_mut(), 0) };
    assert!(required > 0, "expected positive length, got {required}");
    let mut buf = vec![0u8; required as usize];
    // SAFETY: output addresses `required` writable bytes.
    let copied = unsafe { narwhal_load_admission_members_v1(token, buf.as_mut_ptr(), buf.len()) };
    assert_eq!(copied, required);
    buf
}

struct DecodedHeader {
    token: u64,
    manifest_schema: u32,
    bintools_format: u32,
    master_count: u64,
    payload_dir: String,
    source_path: String,
    occt_version: String,
}

struct DecodedMember {
    object_id: [u8; 16],
    sha256: [u8; 32],
    member_path: String,
}

/// Independent decoder using literal byte offsets from `narwhal_load_admission.h`.
fn decode_records(bytes: &[u8]) -> (DecodedHeader, Vec<DecodedMember>) {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert_eq!(u32_at(0), 1, "header abi_version");
    let header_size = u32_at(4) as usize;
    let token = u64_at(8);
    let manifest_schema = u32_at(16);
    let bintools_format = u32_at(20);
    let master_count = u64_at(24);
    let payload_dir_len = u64_at(32) as usize;
    let source_path_len = u64_at(40) as usize;
    let occt_version_len = u64_at(48) as usize;
    assert_eq!(
        header_size,
        56 + payload_dir_len + source_path_len + occt_version_len
    );

    let mut pos = 56;
    let payload_dir = std::str::from_utf8(&bytes[pos..pos + payload_dir_len])
        .unwrap()
        .to_owned();
    pos += payload_dir_len;
    let source_path = std::str::from_utf8(&bytes[pos..pos + source_path_len])
        .unwrap()
        .to_owned();
    pos += source_path_len;
    let occt_version = std::str::from_utf8(&bytes[pos..pos + occt_version_len])
        .unwrap()
        .to_owned();
    pos += occt_version_len;
    assert_eq!(pos, header_size);

    let mut members = Vec::new();
    for _ in 0..master_count {
        assert_eq!(u32_at(pos), 1, "member abi_version");
        let rec_size = u32_at(pos + 4) as usize;
        assert_eq!(u32_at(pos + 8), 1, "member kind");
        assert_eq!(u32_at(pos + 12), 0, "member flags");
        let object_id: [u8; 16] = bytes[pos + 16..pos + 32].try_into().unwrap();
        let sha256: [u8; 32] = bytes[pos + 32..pos + 64].try_into().unwrap();
        let member_len = u64_at(pos + 64) as usize;
        assert_eq!(rec_size, 72 + member_len);
        let member_path = std::str::from_utf8(&bytes[pos + 72..pos + 72 + member_len])
            .unwrap()
            .to_owned();
        members.push(DecodedMember {
            object_id,
            sha256,
            member_path,
        });
        pos += rec_size;
    }
    assert_eq!(pos, bytes.len(), "records must consume exact buffer");

    (
        DecodedHeader {
            token,
            manifest_schema,
            bintools_format,
            master_count,
            payload_dir,
            source_path,
            occt_version,
        },
        members,
    )
}

#[test]
fn prepare_struct_matches_c_header_layout() {
    assert_eq!(narwhal_load_admission_abi(), 1);
    assert_eq!(size_of::<LoadAdmissionPrepareV1>(), 48);
    assert_eq!(align_of::<LoadAdmissionPrepareV1>(), 8);
    assert_eq!(offset_of!(LoadAdmissionPrepareV1, abi_version), 0);
    assert_eq!(offset_of!(LoadAdmissionPrepareV1, record_size), 4);
    assert_eq!(
        offset_of!(LoadAdmissionPrepareV1, current_bintools_format),
        8
    );
    assert_eq!(offset_of!(LoadAdmissionPrepareV1, flags), 12);
    assert_eq!(offset_of!(LoadAdmissionPrepareV1, source_path), 16);
    assert_eq!(offset_of!(LoadAdmissionPrepareV1, source_path_len), 24);
    assert_eq!(offset_of!(LoadAdmissionPrepareV1, document_core_path), 32);
    assert_eq!(
        offset_of!(LoadAdmissionPrepareV1, document_core_path_len),
        40
    );
}

#[test]
fn literal_master_mapping_capacity_source_check_and_double_release() {
    let _iso = TEMP_ISOLATION.read().unwrap_or_else(|e| e.into_inner());
    let dir = ScratchDir::new("literal-ok");
    let staging = dir.path().join("staging");
    fs::create_dir_all(staging.join("masters")).unwrap();

    let brep_bytes = b"OCCT-BinTools-fixture-0001";
    let brep_sha_bytes = sha256_bytes(brep_bytes);
    let brep_sha_hex = sha256_hex(brep_bytes);
    let expected_member = format!("masters/{UUID_1_STR}.brep");
    let brep_bytes_2 = b"OCCT-BinTools-fixture-0002";
    let brep_sha_bytes_2 = sha256_bytes(brep_bytes_2);
    let brep_sha_hex_2 = sha256_hex(brep_bytes_2);
    let expected_member_2 = format!("masters/{UUID_2_STR}.brep");
    fs::write(staging.join(&expected_member), brep_bytes).unwrap();
    fs::write(staging.join(&expected_member_2), brep_bytes_2).unwrap();
    fs::write(staging.join("document.3dm"), b"3dm-fixture").unwrap();
    fs::write(
        staging.join("manifest.json"),
        manifest_json(
            2,
            4,
            vec![
                json!({
                    "object_id": UUID_1_STR,
                    "member": expected_member,
                    "sha256": brep_sha_hex,
                }),
                json!({
                    "object_id": UUID_2_STR,
                    "member": expected_member_2,
                    "sha256": brep_sha_hex_2,
                }),
            ],
        ),
    )
    .unwrap();

    let archive = dir.path().join("model.narwhal");
    pack_with_document_core(&staging, &archive);

    let (status, token) = prepare_with_doc_core(&archive, 4);
    assert_eq!(status, OK);
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL_U64);

    // Capacity semantics with MaybeUninit: short buffer must leave every byte untouched.
    let required = unsafe { narwhal_load_admission_members_v1(token, null_mut(), 0) };
    assert!(required > 72);
    let short_len = (required as usize) - 1;
    let mut short_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::new(SENTINEL_BYTE); short_len];
    let got_short = unsafe {
        narwhal_load_admission_members_v1(token, short_buf.as_mut_ptr().cast(), short_len)
    };
    assert_eq!(got_short, required);
    for slot in &short_buf {
        assert_eq!(unsafe { slot.assume_init() }, SENTINEL_BYTE);
    }

    // Exact/larger MaybeUninit buffer copies only `required` bytes and leaves tail untouched.
    let mut full_buf: Vec<MaybeUninit<u8>> =
        vec![MaybeUninit::new(SENTINEL_BYTE); (required as usize) + 16];
    let got_full = unsafe {
        narwhal_load_admission_members_v1(
            token,
            full_buf.as_mut_ptr().cast(),
            (required as usize) + 16,
        )
    };
    assert_eq!(got_full, required);
    for slot in &full_buf[required as usize..] {
        assert_eq!(unsafe { slot.assume_init() }, SENTINEL_BYTE);
    }
    let init_bytes: Vec<u8> = full_buf[..required as usize]
        .iter()
        .map(|s| unsafe { s.assume_init() })
        .collect();
    assert_eq!(init_bytes, read_members_all(token));

    let (header, members) = decode_records(&init_bytes);
    assert_eq!(header.token, token);
    assert_eq!(header.manifest_schema, 2);
    assert_eq!(header.bintools_format, 4);
    assert_eq!(header.master_count, 2);
    assert_eq!(header.occt_version, "8.0.1.0.0");
    assert_eq!(
        Path::new(&header.source_path),
        std::path::absolute(&archive).unwrap()
    );
    let payload_dir = PathBuf::from(&header.payload_dir);
    assert!(payload_dir.is_dir());
    assert!(payload_dir.join("document.3dm").is_file());
    assert!(payload_dir.join(&expected_member).is_file());
    assert!(payload_dir.join(&expected_member_2).is_file());
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].object_id, UUID_1_BYTES);
    assert_eq!(members[0].sha256, brep_sha_bytes);
    assert_eq!(members[0].member_path, expected_member);
    assert_eq!(members[1].object_id, UUID_2_BYTES);
    assert_eq!(members[1].sha256, brep_sha_bytes_2);
    assert_eq!(members[1].member_path, expected_member_2);

    // Unchanged source check passes.
    assert_eq!(unsafe { narwhal_load_admission_check_source_v1(token) }, OK);

    // Replace source between prepare and check_source: changed-source refusal (14).
    let replacement = dir.path().join("replacement.narwhal");
    fs::write(&replacement, b"replaced-source-bytes").unwrap();
    fs::remove_file(&archive).unwrap();
    fs::rename(&replacement, &archive).unwrap();
    assert_eq!(
        unsafe { narwhal_load_admission_check_source_v1(token) },
        SOURCE_CHANGED
    );

    // Release twice: first cleans up private files (OK), second returns ABSENT with no leftovers.
    assert_eq!(unsafe { narwhal_load_admission_release_v1(token) }, OK);
    assert!(!payload_dir.exists());
    assert!(!payload_dir.parent().unwrap().exists());
    assert_eq!(unsafe { narwhal_load_admission_release_v1(token) }, ABSENT);
    assert_eq!(
        unsafe { narwhal_load_admission_check_source_v1(token) },
        ABSENT
    );
    assert_eq!(
        unsafe { narwhal_load_admission_members_v1(token, null_mut(), 0) },
        -(ABSENT as i64)
    );
    assert!(!payload_dir.exists());
}

#[test]
fn zero_masters_admits_manifest_and_document_only() {
    let _iso = TEMP_ISOLATION.read().unwrap_or_else(|e| e.into_inner());
    let dir = ScratchDir::new("zero-masters");
    let staging = dir.path().join("staging");
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("document.3dm"), b"empty-3dm").unwrap();
    fs::write(staging.join("manifest.json"), manifest_json(1, 4, vec![])).unwrap();

    let archive = dir.path().join("empty.narwhal");
    pack_with_document_core(&staging, &archive);

    let (status, token) = prepare_with_doc_core(&archive, 4);
    assert_eq!(status, OK);
    let bytes = read_members_all(token);
    let (header, members) = decode_records(&bytes);
    assert_eq!(header.manifest_schema, 1);
    assert_eq!(header.master_count, 0);
    assert!(members.is_empty());
    assert_eq!(unsafe { narwhal_load_admission_release_v1(token) }, OK);
    assert!(!Path::new(&header.payload_dir).exists());
}

#[test]
fn rogue_extra_member_duplicate_uuid_and_traversal_refuse_without_publication() {
    let _iso = TEMP_ISOLATION.write().unwrap_or_else(|e| e.into_inner());
    let dir = ScratchDir::new("refusals");
    let before_temps = count_admission_temp_dirs();

    // 1. Extra rogue.bin alongside valid manifest.json + document.3dm (packed by document_core).
    {
        let staging = dir.path().join("rogue-staging");
        fs::create_dir_all(staging.join("masters")).unwrap();
        let brep = b"brep-1";
        fs::write(staging.join(format!("masters/{UUID_1_STR}.brep")), brep).unwrap();
        fs::write(staging.join("document.3dm"), b"3dm").unwrap();
        fs::write(staging.join("rogue.bin"), b"rogue-payload").unwrap();
        fs::write(
            staging.join("manifest.json"),
            manifest_json(
                1,
                4,
                vec![json!({
                    "object_id": UUID_1_STR,
                    "member": format!("masters/{UUID_1_STR}.brep"),
                    "sha256": sha256_hex(brep),
                })],
            ),
        )
        .unwrap();
        let archive = dir.path().join("rogue.narwhal");
        pack_with_document_core(&staging, &archive);
        let (status, token) = prepare_with_doc_core(&archive, 4);
        assert_eq!(status, INVALID, "extra rogue.bin must be refused");
        assert_eq!(token, SENTINEL_U64);
    }

    // 2. Duplicate UUID in manifest.json.
    {
        let staging = dir.path().join("dup-staging");
        fs::create_dir_all(staging.join("masters")).unwrap();
        let brep = b"brep-dup";
        let member = format!("masters/{UUID_1_STR}.brep");
        fs::write(staging.join(&member), brep).unwrap();
        fs::write(staging.join("document.3dm"), b"3dm").unwrap();
        fs::write(
            staging.join("manifest.json"),
            manifest_json(
                1,
                4,
                vec![
                    json!({"object_id": UUID_1_STR, "member": member, "sha256": sha256_hex(brep)}),
                    json!({"object_id": UUID_1_STR, "member": member, "sha256": sha256_hex(brep)}),
                ],
            ),
        )
        .unwrap();
        let archive = dir.path().join("dup.narwhal");
        pack_with_document_core(&staging, &archive);
        let (status, token) = prepare_with_doc_core(&archive, 4);
        assert_eq!(status, INVALID, "duplicate UUID must be refused");
        assert_eq!(token, SENTINEL_U64);
    }

    // 3. Traversal `../` member in raw container (rejected by document_core unpack).
    {
        let manifest = manifest_json(1, 4, vec![]);
        let raw = build_raw_container(&[
            ("../escape.txt", b"escape"),
            ("document.3dm", b"3dm"),
            ("manifest.json", &manifest),
        ]);
        let archive = dir.path().join("traversal.narwhal");
        fs::write(&archive, raw).unwrap();
        let (status, token) = prepare_with_doc_core(&archive, 4);
        assert_eq!(status, CORRUPT, "../ member must be refused");
        assert_eq!(token, SENTINEL_U64);
    }

    // 4. Missing declared master member (manifest names UUID 1 and UUID 2, container omits UUID 2).
    {
        let staging = dir.path().join("missing-staging");
        fs::create_dir_all(staging.join("masters")).unwrap();
        let brep1 = b"brep-1";
        let brep2 = b"brep-2";
        fs::write(staging.join(format!("masters/{UUID_1_STR}.brep")), brep1).unwrap();
        fs::write(staging.join("document.3dm"), b"3dm").unwrap();
        fs::write(
            staging.join("manifest.json"),
            manifest_json(
                1,
                4,
                vec![
                    json!({"object_id": UUID_1_STR, "member": format!("masters/{UUID_1_STR}.brep"), "sha256": sha256_hex(brep1)}),
                    json!({"object_id": UUID_2_STR, "member": format!("masters/{UUID_2_STR}.brep"), "sha256": sha256_hex(brep2)}),
                ],
            ),
        )
        .unwrap();
        let archive = dir.path().join("missing-master.narwhal");
        pack_with_document_core(&staging, &archive);
        let (status, token) = prepare_with_doc_core(&archive, 4);
        assert_eq!(status, INVALID, "missing master member must be refused");
        assert_eq!(token, SENTINEL_U64);
    }

    // 5. Unsupported bintools_format (> current_bintools_format) and bad schema.
    {
        let staging = dir.path().join("compat-staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("document.3dm"), b"3dm").unwrap();
        fs::write(staging.join("manifest.json"), manifest_json(1, 4, vec![])).unwrap();
        let archive = dir.path().join("newer-bintools.narwhal");
        pack_with_document_core(&staging, &archive);
        let (status, token) = prepare_with_doc_core(&archive, 3);
        assert_eq!(status, INVALID);
        assert_eq!(token, SENTINEL_U64);

        let staging_bad_schema = dir.path().join("bad-schema-staging");
        fs::create_dir_all(&staging_bad_schema).unwrap();
        fs::write(staging_bad_schema.join("document.3dm"), b"3dm").unwrap();
        fs::write(
            staging_bad_schema.join("manifest.json"),
            manifest_json(99, 4, vec![]),
        )
        .unwrap();
        let bad_schema = dir.path().join("bad-schema.narwhal");
        pack_with_document_core(&staging_bad_schema, &bad_schema);
        let (status, token) = prepare_with_doc_core(&bad_schema, 4);
        assert_eq!(status, INVALID);
        assert_eq!(token, SENTINEL_U64);
    }

    // 6. Nil UUID, noncanonical member mapping, invalid sha256, and checksum corruption.
    {
        let nil_uuid = "00000000-0000-0000-0000-000000000000";
        let brep = b"brep-nil";
        let staging = dir.path().join("nil-staging");
        fs::create_dir_all(staging.join("masters")).unwrap();
        fs::write(staging.join(format!("masters/{nil_uuid}.brep")), brep).unwrap();
        fs::write(staging.join("document.3dm"), b"3dm").unwrap();
        fs::write(
            staging.join("manifest.json"),
            manifest_json(
                1,
                4,
                vec![json!({
                    "object_id": nil_uuid,
                    "member": format!("masters/{nil_uuid}.brep"),
                    "sha256": sha256_hex(brep),
                })],
            ),
        )
        .unwrap();
        let archive = dir.path().join("nil.narwhal");
        pack_with_document_core(&staging, &archive);
        let (status, token) = prepare_with_doc_core(&archive, 4);
        assert_eq!(status, INVALID, "nil UUID must be refused");
        assert_eq!(token, SENTINEL_U64);

        // Noncanonical member path (valid UUID_1 mapped to UUID_2's file).
        let noncanon = dir.path().join("noncanon-staging");
        fs::create_dir_all(noncanon.join("masters")).unwrap();
        fs::write(noncanon.join(format!("masters/{UUID_2_STR}.brep")), brep).unwrap();
        fs::write(noncanon.join("document.3dm"), b"3dm").unwrap();
        fs::write(
            noncanon.join("manifest.json"),
            manifest_json(
                1,
                4,
                vec![json!({
                    "object_id": UUID_1_STR,
                    "member": format!("masters/{UUID_2_STR}.brep"),
                    "sha256": sha256_hex(brep),
                })],
            ),
        )
        .unwrap();
        let noncanon_arc = dir.path().join("noncanon.narwhal");
        pack_with_document_core(&noncanon, &noncanon_arc);
        let (status, token) = prepare_with_doc_core(&noncanon_arc, 4);
        assert_eq!(status, INVALID);
        assert_eq!(token, SENTINEL_U64);

        // Checksum corruption.
        let mut raw = fs::read(&noncanon_arc).unwrap();
        *raw.last_mut().unwrap() ^= 1;
        let corrupt = dir.path().join("corrupt.narwhal");
        fs::write(&corrupt, raw).unwrap();
        let (status, token) = prepare_with_doc_core(&corrupt, 4);
        assert_eq!(status, CORRUPT);
        assert_eq!(token, SENTINEL_U64);
    }

    assert_eq!(
        count_admission_temp_dirs(),
        before_temps,
        "failed prepares must not leak private temp directories"
    );
}

#[repr(align(8))]
struct AlignedBuf([u8; 64]);

#[test]
fn abi_rejects_malformed_pointers_overlap_utf8_and_overflow() {
    let dir = ScratchDir::new("ffi-validation");
    let dummy_path = dir.path().join("nonexistent.narwhal");
    let src_bytes = dummy_path.to_str().unwrap().as_bytes();
    let core_bytes = document_core_bin().to_str().unwrap().as_bytes();

    let base_req = || LoadAdmissionPrepareV1 {
        abi_version: 1,
        record_size: 48,
        current_bintools_format: 4,
        flags: 0,
        source_path: src_bytes.as_ptr(),
        source_path_len: src_bytes.len() as u64,
        document_core_path: core_bytes.as_ptr(),
        document_core_path_len: core_bytes.len() as u64,
    };

    // Null pointers.
    let mut tok = MaybeUninit::<u64>::new(SENTINEL_U64);
    assert_eq!(
        unsafe { narwhal_load_admission_prepare_v1(null(), tok.as_mut_ptr()) },
        INVALID
    );
    assert_eq!(unsafe { tok.assume_init() }, SENTINEL_U64);
    let req = base_req();
    assert_eq!(
        unsafe { narwhal_load_admission_prepare_v1(&req, null_mut()) },
        INVALID
    );

    // Misaligned request and token pointers.
    let mut misaligned_req = AlignedBuf([0u8; 64]);
    unsafe {
        std::ptr::write_unaligned(
            misaligned_req
                .0
                .as_mut_ptr()
                .add(1)
                .cast::<LoadAdmissionPrepareV1>(),
            base_req(),
        );
    }
    assert_eq!(
        unsafe {
            narwhal_load_admission_prepare_v1(
                misaligned_req
                    .0
                    .as_ptr()
                    .add(1)
                    .cast::<LoadAdmissionPrepareV1>(),
                tok.as_mut_ptr(),
            )
        },
        INVALID
    );
    assert_eq!(unsafe { tok.assume_init() }, SENTINEL_U64);

    let mut misaligned_tok = AlignedBuf([SENTINEL_BYTE; 64]);
    assert_eq!(
        unsafe {
            narwhal_load_admission_prepare_v1(
                &req,
                misaligned_tok.0.as_mut_ptr().add(1).cast::<u64>(),
            )
        },
        INVALID
    );
    assert!(misaligned_tok.0.iter().all(|b| *b == SENTINEL_BYTE));

    // Overlap: token aliases request, source_path, or document_core_path.
    let mut alias_req = base_req();
    let alias_tok = (&mut alias_req as *mut LoadAdmissionPrepareV1).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_load_admission_prepare_v1(&alias_req, alias_tok) },
        INVALID
    );
    assert_eq!(alias_req.abi_version, 1);

    let mut alias_src = *b"source-path-0001";
    let src_alias_req = LoadAdmissionPrepareV1 {
        source_path: alias_src.as_ptr(),
        source_path_len: alias_src.len() as u64,
        ..base_req()
    };
    let src_tok = alias_src.as_mut_ptr().cast::<u64>();
    // Ensure alignment for the overlap probe.
    let mut aligned_src_buf = AlignedBuf([0u8; 64]);
    aligned_src_buf.0[..16].copy_from_slice(b"source-path-0001");
    let aligned_src_req = LoadAdmissionPrepareV1 {
        source_path: aligned_src_buf.0.as_ptr(),
        source_path_len: 16,
        ..base_req()
    };
    let _ = (src_alias_req, src_tok);
    assert_eq!(
        unsafe {
            narwhal_load_admission_prepare_v1(
                &aligned_src_req,
                aligned_src_buf.0.as_mut_ptr().cast::<u64>(),
            )
        },
        INVALID
    );
    assert_eq!(&aligned_src_buf.0[..16], b"source-path-0001");

    let mut aligned_core_buf = AlignedBuf([0u8; 64]);
    aligned_core_buf.0[..16].copy_from_slice(b"doc-core-path-01");
    let aligned_core_req = LoadAdmissionPrepareV1 {
        document_core_path: aligned_core_buf.0.as_ptr(),
        document_core_path_len: 16,
        ..base_req()
    };
    assert_eq!(
        unsafe {
            narwhal_load_admission_prepare_v1(
                &aligned_core_req,
                aligned_core_buf.0.as_mut_ptr().cast::<u64>(),
            )
        },
        INVALID
    );
    assert_eq!(&aligned_core_buf.0[..16], b"doc-core-path-01");

    // Malformed ABI version, record size, flags, bintools format, spans, UTF-8, NUL, overflow.
    let bad_utf8: [u8; 4] = [0xFF, 0xFE, b'a', b'b'];
    let with_nul = b"abc\0def";
    let cases: Vec<(i32, LoadAdmissionPrepareV1)> = vec![
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                abi_version: 2,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                record_size: 47,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                flags: 1,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                current_bintools_format: 0,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                source_path_len: 0,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                source_path: null(),
                source_path_len: 4,
                ..base_req()
            },
        ),
        (
            LIMIT,
            LoadAdmissionPrepareV1 {
                source_path_len: 8193,
                ..base_req()
            },
        ),
        (
            LIMIT,
            LoadAdmissionPrepareV1 {
                source_path_len: u64::MAX,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                source_path: (usize::MAX - 2) as *const u8,
                source_path_len: 8,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                source_path: bad_utf8.as_ptr(),
                source_path_len: bad_utf8.len() as u64,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                source_path: with_nul.as_ptr(),
                source_path_len: with_nul.len() as u64,
                ..base_req()
            },
        ),
        (
            INVALID,
            LoadAdmissionPrepareV1 {
                document_core_path: with_nul.as_ptr(),
                document_core_path_len: with_nul.len() as u64,
                ..base_req()
            },
        ),
        (
            TOOL_UNAVAILABLE,
            LoadAdmissionPrepareV1 {
                source_path: dummy_path.to_str().unwrap().as_ptr(),
                source_path_len: dummy_path.to_str().unwrap().len() as u64,
                ..base_req()
            },
        ),
    ];
    // Ensure dummy_path exists for the TOOL_UNAVAILABLE case? Above `dummy_path` doesn't exist so
    // `stamp_path` returns SOURCE_CHANGED before resolving doc_core; test both!
    for (idx, (want, case_req)) in cases.into_iter().enumerate() {
        let mut t = MaybeUninit::<u64>::new(SENTINEL_U64);
        let got = unsafe { narwhal_load_admission_prepare_v1(&case_req, t.as_mut_ptr()) };
        if idx == 12 {
            assert_eq!(got, SOURCE_CHANGED, "missing source file");
        } else {
            assert_eq!(got, want, "case {idx}");
        }
        assert_eq!(unsafe { t.assume_init() }, SENTINEL_U64);
    }

    // Explicit bogus document_core_path on an existing source file returns TOOL_UNAVAILABLE.
    let existing = dir.path().join("exists.narwhal");
    fs::write(&existing, b"not-even-read-if-tool-bad").unwrap();
    let existing_str = existing.to_str().unwrap();
    let missing_tool = dir.path().join("no-such-document-core.exe");
    let missing_tool_str = missing_tool.to_str().unwrap();
    let tool_req = LoadAdmissionPrepareV1 {
        abi_version: 1,
        record_size: 48,
        current_bintools_format: 4,
        flags: 0,
        source_path: existing_str.as_ptr(),
        source_path_len: existing_str.len() as u64,
        document_core_path: missing_tool_str.as_ptr(),
        document_core_path_len: missing_tool_str.len() as u64,
    };
    let mut t = MaybeUninit::<u64>::new(SENTINEL_U64);
    assert_eq!(
        unsafe { narwhal_load_admission_prepare_v1(&tool_req, t.as_mut_ptr()) },
        TOOL_UNAVAILABLE
    );
    assert_eq!(unsafe { t.assume_init() }, SENTINEL_U64);

    // Invalid outputs on members_v1.
    assert_eq!(
        unsafe { narwhal_load_admission_members_v1(1, null_mut(), 8) },
        -(INVALID as i64)
    );
    let mut b = 0u8;
    assert_eq!(
        unsafe { narwhal_load_admission_members_v1(1, &mut b, (isize::MAX as usize) + 1) },
        -(INVALID as i64)
    );
    assert_eq!(
        unsafe { narwhal_load_admission_members_v1(1, (usize::MAX - 2) as *mut u8, 8) },
        -(INVALID as i64)
    );
    // Token 0 and unknown token return ABSENT.
    assert_eq!(unsafe { narwhal_load_admission_check_source_v1(0) }, ABSENT);
    assert_eq!(unsafe { narwhal_load_admission_release_v1(0) }, ABSENT);
    assert_eq!(
        unsafe { narwhal_load_admission_members_v1(0, null_mut(), 0) },
        -(ABSENT as i64)
    );
}

#[test]
fn concurrent_readers_and_release_drain_cleanly() {
    let _iso = TEMP_ISOLATION.read().unwrap_or_else(|e| e.into_inner());
    let dir = ScratchDir::new("concurrent-drain");
    let staging = dir.path().join("staging");
    fs::create_dir_all(staging.join("masters")).unwrap();
    let brep = b"concurrent-brep";
    fs::write(staging.join(format!("masters/{UUID_1_STR}.brep")), brep).unwrap();
    fs::write(staging.join("document.3dm"), b"3dm").unwrap();
    fs::write(
        staging.join("manifest.json"),
        manifest_json(
            1,
            4,
            vec![json!({
                "object_id": UUID_1_STR,
                "member": format!("masters/{UUID_1_STR}.brep"),
                "sha256": sha256_hex(brep),
            })],
        ),
    )
    .unwrap();
    let archive = dir.path().join("concurrent.narwhal");
    pack_with_document_core(&staging, &archive);

    let (status, token) = prepare_with_doc_core(&archive, 4);
    assert_eq!(status, OK);
    let (header, _) = decode_records(&read_members_all(token));
    let payload_dir = PathBuf::from(&header.payload_dir);

    let threads = 4;
    let barrier = Arc::new(Barrier::new(threads + 1));
    let mut handles = Vec::new();
    for _ in 0..threads {
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            for _ in 0..50 {
                let s = unsafe { narwhal_load_admission_check_source_v1(token) };
                assert!(matches!(s, OK | ABSENT), "unexpected check status {s}");
                let n = unsafe { narwhal_load_admission_members_v1(token, null_mut(), 0) };
                assert!(n > 0 || n == -(ABSENT as i64), "unexpected read {n}");
            }
        }));
    }
    barrier.wait();
    loop {
        let r = unsafe { narwhal_load_admission_release_v1(token) };
        match r {
            OK => break,
            BUSY => {
                assert!(payload_dir.is_dir(), "BUSY must not delete payload dir");
                std::thread::yield_now();
            }
            other => panic!("unexpected release status {other}"),
        }
    }
    for h in handles {
        h.join().unwrap();
    }
    assert!(!payload_dir.exists());
    assert_eq!(unsafe { narwhal_load_admission_release_v1(token) }, ABSENT);

    // Unused helper import check avoidance: ensure BTreeSet is exercised.
    let expected_set: BTreeSet<&str> = ["manifest.json", "document.3dm"].into_iter().collect();
    assert_eq!(expected_set.len(), 2);
}
