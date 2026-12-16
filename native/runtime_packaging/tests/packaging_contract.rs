// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline-verifiable packaging provenance, symbol-manifest, and isolated
//! installed-candidate smoke qualification tests (#236).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use narwhal_runtime_packaging::canonical::parse_json_object;
use narwhal_runtime_packaging::elf::exported_functions;
use narwhal_runtime_packaging::host_core_abi_handshake;
use narwhal_runtime_packaging::install::{
    install_candidate, qualify_installed_candidate, uninstall_candidate, upgrade_candidate,
    upgrade_candidate_with_hook, CandidatePayload, INSTALL_STATE_FILE, RUNTIME_PROVENANCE_FILE,
    SDK_MARKER_FILE,
};
use narwhal_runtime_packaging::launch::check_probe_output;
use narwhal_runtime_packaging::provenance::{
    compute_patch_provenance, load_snapshot_sdk_pins, verify_header_symbol_manifest, BuildRecord,
    ExpectedIdentity, PackagingError, SnapshotSdkPins, BLENDER_SOURCE_COMMIT, BLENDER_VERSION,
    BUILD_RECORD_SCHEMA, FORBIDDEN_DEV_MARKERS, HOST_CORE_ABI_VERSION, PLATFORM, PRODUCT,
    REQUIRED_HOST_CORE_SYMBOLS, REQUIRED_PATCH_INPUTS, REQUIRED_RUNTIME_EXPORTS,
    REQUIRED_RUNTIME_MARKERS, RUNTIME_FLAVOR, SNAPSHOT_SDK_MODULE_RELPATH,
};
use narwhal_runtime_packaging::sha256::{sha256_hex, Sha256};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("native dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("narwhal-pkg236-{tag}-{}-{id}", std::process::id()));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One dynamic symbol: name, info (binding << 4 | type), visibility, section index.
type Symbol<'a> = (&'a str, u8, u8, u16);
const GLOBAL_FUNCTION: u8 = 0x12;

/// A minimal x86-64 ELF file: header, names, symbols, then the section table, written from the
/// ELF-64 layout without the reader under test.
fn synthetic_elf(symbols: &[Symbol<'_>]) -> Vec<u8> {
    let mut names = vec![0_u8];
    let mut table = vec![0_u8; 24];
    for (name, info, visibility, section) in symbols {
        table.extend_from_slice(&(names.len() as u32).to_le_bytes());
        table.extend_from_slice(&[*info, *visibility]);
        table.extend_from_slice(&section.to_le_bytes());
        table.extend_from_slice(&[0; 16]);
        names.extend_from_slice(name.as_bytes());
        names.push(0);
    }
    let names_at = 64_u64;
    let table_at = names_at + names.len() as u64;
    let sections_at = table_at + table.len() as u64;
    let mut file = b"\x7fELF\x02\x01\x01".to_vec();
    file.resize(16, 0);
    file.extend_from_slice(&3_u16.to_le_bytes()); // position-independent executable
    file.extend_from_slice(&62_u16.to_le_bytes()); // x86-64
    file.resize(40, 0);
    file.extend_from_slice(&sections_at.to_le_bytes());
    file.resize(58, 0);
    file.extend_from_slice(&64_u16.to_le_bytes());
    file.extend_from_slice(&3_u16.to_le_bytes());
    file.resize(64, 0);
    file.extend_from_slice(&names);
    file.extend_from_slice(&table);
    file.resize(file.len() + 64, 0); // the null section
    for (kind, at, len, link) in [
        (11_u32, table_at, table.len() as u64, 2_u32),
        (3, names_at, names.len() as u64, 0),
    ] {
        let mut section = vec![0_u8; 64];
        section[4..8].copy_from_slice(&kind.to_le_bytes());
        section[24..32].copy_from_slice(&at.to_le_bytes());
        section[32..40].copy_from_slice(&len.to_le_bytes());
        section[40..44].copy_from_slice(&link.to_le_bytes());
        file.extend_from_slice(&section);
    }
    file
}

fn runtime_exports() -> Vec<Symbol<'static>> {
    REQUIRED_RUNTIME_EXPORTS
        .iter()
        .map(|name| (*name, GLOBAL_FUNCTION, 0, 1))
        .collect()
}

fn synthetic_runtime_binary(version_tag: &str) -> Vec<u8> {
    runtime_binary_with(&runtime_exports(), version_tag)
}

fn runtime_binary_with(symbols: &[Symbol<'_>], version_tag: &str) -> Vec<u8> {
    let mut bytes = synthetic_elf(symbols);
    bytes.extend_from_slice(format!("Narwhal 3D 5.2.2 candidate {version_tag}\n").as_bytes());
    for &marker in &REQUIRED_RUNTIME_MARKERS {
        bytes.extend_from_slice(marker.as_bytes());
        bytes.push(b'\n');
    }
    bytes
}

fn synthetic_sdk_module(version_tag: &str) -> Vec<u8> {
    format!("\x7fELF-synthetic-snapshot-sdk-{version_tag}\nnarwhal_rhino3dm_document_snapshot_v1\n")
        .into_bytes()
}

fn make_fixture(
    version: &str,
    source_revision: &str,
    epoch: u64,
    patch_aggregate: &str,
) -> (Vec<u8>, Vec<u8>, ExpectedIdentity, BuildRecord) {
    let runtime_bytes = synthetic_runtime_binary(version);
    let sdk_bytes = synthetic_sdk_module(version);
    let runtime_sha = sha256_hex(&runtime_bytes);
    let sdk_sha = sha256_hex(&sdk_bytes);

    let pins = SnapshotSdkPins {
        wheel: "rhino3dm-8.35.0-cp313-cp313-linux_x86_64.whl".into(),
        wheel_sha256: sha256_hex(format!("wheel-{version}").as_bytes()),
        module: SNAPSHOT_SDK_MODULE_RELPATH.into(),
        module_sha256: sdk_sha.clone(),
        receipt_sha256: sha256_hex(format!("receipt-{version}").as_bytes()),
        export: "narwhal_rhino3dm_document_snapshot_v1".into(),
    };

    let expected = ExpectedIdentity {
        candidate_version: version.into(),
        source_revision: source_revision.into(),
        build_source_date_epoch: epoch,
        patch_aggregate_sha256: patch_aggregate.into(),
        snapshot_pins: pins.clone(),
    };

    let record = BuildRecord {
        schema: BUILD_RECORD_SCHEMA,
        product: PRODUCT.into(),
        platform: PLATFORM.into(),
        runtime_flavor: RUNTIME_FLAVOR.into(),
        blender_version: BLENDER_VERSION.into(),
        blender_source_commit: BLENDER_SOURCE_COMMIT.into(),
        candidate_version: version.into(),
        source_revision: source_revision.into(),
        build_source_date_epoch: epoch,
        patch_aggregate_sha256: patch_aggregate.into(),
        host_core_abi_version: HOST_CORE_ABI_VERSION,
        runtime_binary_sha256: runtime_sha,
        runtime_binary_size: runtime_bytes.len() as u64,
        snapshot_sdk_wheel_sha256: pins.wheel_sha256,
        snapshot_sdk_module_sha256: pins.module_sha256,
        snapshot_sdk_receipt_sha256: pins.receipt_sha256,
        snapshot_sdk_runtime_qualified: false,
        runtime_markers: REQUIRED_RUNTIME_MARKERS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        symbol_manifest: REQUIRED_HOST_CORE_SYMBOLS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    };

    (runtime_bytes, sdk_bytes, expected, record)
}

#[test]
fn sha256_matches_nist_vectors_and_incremental_updates() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let msg = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    assert_eq!(
        sha256_hex(msg),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let mut inc = Sha256::new();
    for chunk in msg.chunks(5) {
        inc.update(chunk);
    }
    assert_eq!(
        narwhal_runtime_packaging::sha256::hex(&inc.finalize()),
        sha256_hex(msg)
    );
}

#[test]
fn canonical_json_rejects_duplicate_keys_and_trailing_garbage() {
    assert!(parse_json_object(r#"{"a": 1, "a": 2}"#).is_err());
    assert!(parse_json_object(r#"{"a": 1} trailing"#).is_err());
    assert!(parse_json_object(r#"[1, 2, 3]"#).is_err());
    let parsed = parse_json_object(r#"{"ok": true, "n": 42}"#).expect("valid object");
    assert_eq!(parsed.len(), 2);
}

#[test]
fn repo_patch_inputs_symbols_and_snapshot_pins_match_authoritative_sources() {
    let root = repo_root();

    // 1. Reproducible patch provenance on actual repository inputs.
    let first = compute_patch_provenance(&root).expect("compute patch provenance #1");
    let second = compute_patch_provenance(&root).expect("compute patch provenance #2");
    assert_eq!(first, second, "patch provenance must be deterministic");
    assert_eq!(first.inputs.len(), REQUIRED_PATCH_INPUTS.len());
    assert!(REQUIRED_PATCH_INPUTS.windows(2).all(|w| w[0] < w[1]));

    // 2. Cross-check against the Linux release assembler and verifier. Main ported both to
    //    Rust (native/source_tools linux-release), and they share one PATCH_INPUTS list.
    let release = fs::read_to_string(root.join("native/source_tools/src/linux_release.rs"))
        .expect("read source_tools linux_release.rs");
    let body = release
        .split("pub const PATCH_INPUTS: [&str; ")
        .nth(1)
        .and_then(|rest| rest.split_once("= ["))
        .and_then(|(_, list)| list.split_once("];"))
        .map(|(list, _)| list)
        .expect("linux_release.rs PATCH_INPUTS");
    let mut release_inputs: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
    release_inputs.sort_unstable();
    assert_eq!(
        release_inputs,
        REQUIRED_PATCH_INPUTS.to_vec(),
        "linux-release PATCH_INPUTS and REQUIRED_PATCH_INPUTS differ"
    );

    // 3. Verify every required C ABI symbol is declared in native/host_core/include/host_core.h.
    let header = fs::read_to_string(root.join("native/host_core/include/host_core.h"))
        .expect("read host_core.h");
    let symbols = verify_header_symbol_manifest(&header).expect("host_core.h symbol manifest");
    assert_eq!(symbols.len(), REQUIRED_HOST_CORE_SYMBOLS.len());

    // 4. Verify packaging/linux-x86_64-snapshot-sdk.json matches narwhal3d/native_document_observer.py.
    let pins = load_snapshot_sdk_pins(&root.join("packaging/linux-x86_64-snapshot-sdk.json"))
        .expect("load snapshot SDK pins");
    let observer_py = fs::read_to_string(root.join("narwhal3d/native_document_observer.py"))
        .expect("read native_document_observer.py");
    assert!(observer_py.contains(&pins.wheel_sha256));
    assert!(observer_py.contains(&pins.module_sha256));
    assert!(observer_py.contains(&pins.receipt_sha256));
    assert!(observer_py.contains("runtime_qualified=False"));

    // 5. Live statically linked host-core ABI handshake.
    assert_eq!(
        host_core_abi_handshake().expect("host_core ABI handshake"),
        HOST_CORE_ABI_VERSION
    );
}

#[test]
fn reproducible_build_record_is_byte_identical_for_same_inputs() {
    let root = repo_root();
    let prov = compute_patch_provenance(&root).expect("patch provenance");
    let rev = "a".repeat(40);
    let (_b1, _s1, _e1, rec1) = make_fixture(
        "0.4.16-pilot.1",
        &rev,
        1_760_000_000,
        &prov.aggregate_sha256,
    );
    let (_b2, _s2, _e2, rec2) = make_fixture(
        "0.4.16-pilot.1",
        &rev,
        1_760_000_000,
        &prov.aggregate_sha256,
    );

    let json1 = rec1.to_canonical_json();
    let json2 = rec2.to_canonical_json();
    assert_eq!(json1, json2);
    assert_eq!(rec1.canonical_sha256(), rec2.canonical_sha256());

    let roundtrip = BuildRecord::from_json(&json1).expect("parse canonical build record");
    assert_eq!(roundtrip, rec1);

    let mut modified = rec1.clone();
    modified.build_source_date_epoch += 1;
    assert_ne!(modified.canonical_sha256(), rec1.canonical_sha256());
}

#[test]
fn install_qualify_upgrade_and_uninstall_lifecycle() {
    let repo = repo_root();
    let prov = compute_patch_provenance(&repo).expect("patch provenance");
    let scratch = TempDir::new("lifecycle");
    let install_root = scratch.path().join("candidate-prefix");
    let rev = "1".repeat(40);

    // 1. Fresh install v1.
    let (bin1, sdk1, expected1, record1) = make_fixture(
        "0.4.16-pilot.1",
        &rev,
        1_760_000_001,
        &prov.aggregate_sha256,
    );
    let payload1 = CandidatePayload {
        record: record1.clone(),
        runtime_binary: &bin1,
        snapshot_sdk_module: &sdk1,
    };
    let receipt1 =
        install_candidate(&install_root, &payload1, &expected1).expect("install v1 candidate");
    assert_eq!(receipt1.candidate_version, "0.4.16-pilot.1");
    assert_eq!(receipt1.build_record_sha256, record1.canonical_sha256());

    // Refuses double install on same root.
    assert!(matches!(
        install_candidate(&install_root, &payload1, &expected1),
        Err(PackagingError::IncompatibleArtifact(_))
    ));

    // 2. Qualify installed v1.
    let report1 = qualify_installed_candidate(&install_root, &expected1).expect("qualify v1");
    assert_eq!(report1.candidate_version, "0.4.16-pilot.1");
    assert_eq!(report1.source_revision, rev);
    assert_eq!(report1.patch_aggregate_sha256, prov.aggregate_sha256);
    assert_eq!(report1.host_core_abi_version, HOST_CORE_ABI_VERSION);
    assert_eq!(
        report1.verified_marker_count,
        REQUIRED_RUNTIME_MARKERS.len()
    );
    assert_eq!(
        report1.verified_symbol_count,
        REQUIRED_HOST_CORE_SYMBOLS.len()
    );
    assert!(!report1.snapshot_sdk_runtime_qualified);

    // 3. Atomic upgrade v1 -> v2.
    let rev2 = "2".repeat(40);
    let (bin2, sdk2, expected2, record2) = make_fixture(
        "0.4.16-pilot.2",
        &rev2,
        1_760_000_002,
        &prov.aggregate_sha256,
    );
    let payload2 = CandidatePayload {
        record: record2.clone(),
        runtime_binary: &bin2,
        snapshot_sdk_module: &sdk2,
    };
    let upgrade =
        upgrade_candidate(&install_root, &payload2, &expected2).expect("upgrade v1 -> v2");
    assert_eq!(upgrade.previous_version, "0.4.16-pilot.1");
    assert_eq!(upgrade.candidate_version, "0.4.16-pilot.2");
    assert!(!install_root.join(".staging").exists());
    assert!(!install_root.join(".backup").exists());

    // v1 expectation no longer qualifies; v2 qualifies cleanly.
    assert!(qualify_installed_candidate(&install_root, &expected1).is_err());
    let report2 = qualify_installed_candidate(&install_root, &expected2).expect("qualify v2");
    assert_eq!(report2.candidate_version, "0.4.16-pilot.2");
    assert_eq!(report2.source_revision, rev2);

    // Same-version upgrade is refused explicitly.
    assert!(matches!(
        upgrade_candidate(&install_root, &payload2, &expected2),
        Err(PackagingError::IncompatibleArtifact(_))
    ));

    // 4. Clean uninstall leaves zero managed artifacts and subsequent qualification refuses.
    let removed = uninstall_candidate(&install_root).expect("uninstall v2");
    assert_eq!(removed.removed_version, "0.4.16-pilot.2");
    assert!(!install_root.join("current").exists());
    assert!(!install_root.join(INSTALL_STATE_FILE).exists());
    assert!(matches!(
        qualify_installed_candidate(&install_root, &expected2),
        Err(PackagingError::AbsentArtifact(_))
    ));
}

#[test]
fn refuses_absent_and_incompatible_native_artifacts() {
    let repo = repo_root();
    let prov = compute_patch_provenance(&repo).expect("patch provenance");
    let scratch = TempDir::new("incompatible");
    let rev = "3".repeat(40);

    let (bin, sdk, expected, record) = make_fixture(
        "0.4.16-pilot.1",
        &rev,
        1_760_000_010,
        &prov.aggregate_sha256,
    );

    // Absent root is refused explicitly.
    assert!(matches!(
        qualify_installed_candidate(&scratch.path().join("does-not-exist"), &expected),
        Err(PackagingError::AbsentArtifact(_))
    ));

    // Wrong ABI version is refused before staging.
    let mut bad_abi = record.clone();
    bad_abi.host_core_abi_version = HOST_CORE_ABI_VERSION + 1;
    assert!(matches!(
        install_candidate(
            &scratch.path().join("bad-abi"),
            &CandidatePayload {
                record: bad_abi,
                runtime_binary: &bin,
                snapshot_sdk_module: &sdk,
            },
            &expected,
        ),
        Err(PackagingError::AbiMismatch { .. })
    ));

    // Forged snapshot_sdk_runtime_qualified=true is refused explicitly.
    let mut forged_sdk = record.clone();
    forged_sdk.snapshot_sdk_runtime_qualified = true;
    assert!(matches!(
        install_candidate(
            &scratch.path().join("forged-sdk"),
            &CandidatePayload {
                record: forged_sdk,
                runtime_binary: &bin,
                snapshot_sdk_module: &sdk,
            },
            &expected,
        ),
        Err(PackagingError::SnapshotSdkDrift(_))
    ));

    // Missing any required symbol in symbol_manifest is refused.
    let mut missing_sym = record.clone();
    missing_sym.symbol_manifest.pop();
    assert!(matches!(
        install_candidate(
            &scratch.path().join("missing-sym"),
            &CandidatePayload {
                record: missing_sym,
                runtime_binary: &bin,
                snapshot_sdk_module: &sdk,
            },
            &expected,
        ),
        Err(PackagingError::IncompatibleArtifact(_))
    ));

    // Missing EVERY required binary marker one-by-one is refused.
    for &marker in &REQUIRED_RUNTIME_MARKERS {
        let stripped = String::from_utf8_lossy(&bin)
            .replace(marker, "REMOVED_MARKER")
            .into_bytes();
        let mut rec = record.clone();
        rec.runtime_binary_sha256 = sha256_hex(&stripped);
        rec.runtime_binary_size = stripped.len() as u64;
        assert!(
            matches!(
                install_candidate(
                    &scratch.path().join("missing-marker"),
                    &CandidatePayload {
                        record: rec,
                        runtime_binary: &stripped,
                        snapshot_sdk_module: &sdk,
                    },
                    &expected,
                ),
                Err(PackagingError::IncompatibleArtifact(_))
            ),
            "omitted binary marker {marker} was not refused"
        );
    }

    // Install a valid candidate, then inject forbidden official dev runtime markers.
    let valid_root = scratch.path().join("dev-marker-check");
    install_candidate(
        &valid_root,
        &CandidatePayload {
            record,
            runtime_binary: &bin,
            snapshot_sdk_module: &sdk,
        },
        &expected,
    )
    .expect("install valid candidate");

    for &dev_marker in &FORBIDDEN_DEV_MARKERS {
        let p = valid_root.join("current").join(dev_marker);
        fs::write(&p, b"{}").expect("write dev marker");
        assert!(matches!(
            qualify_installed_candidate(&valid_root, &expected),
            Err(PackagingError::IncompatibleArtifact(_))
        ));
        fs::remove_file(&p).expect("remove dev marker");
    }
    assert!(qualify_installed_candidate(&valid_root, &expected).is_ok());
}

#[test]
fn handles_interrupted_missing_corrupted_and_failed_upgrade_safely() {
    let repo = repo_root();
    let prov = compute_patch_provenance(&repo).expect("patch provenance");
    let scratch = TempDir::new("interrupted");
    let root = scratch.path().join("candidate");
    let rev = "4".repeat(40);

    let (bin1, sdk1, expected1, record1) = make_fixture(
        "0.4.16-pilot.1",
        &rev,
        1_760_000_020,
        &prov.aggregate_sha256,
    );
    install_candidate(
        &root,
        &CandidatePayload {
            record: record1.clone(),
            runtime_binary: &bin1,
            snapshot_sdk_module: &sdk1,
        },
        &expected1,
    )
    .expect("install v1");

    // 1. Interrupted upgrade / leftover .staging directory is refused explicitly.
    fs::create_dir(root.join(".staging")).expect("simulate leftover staging");
    assert!(matches!(
        qualify_installed_candidate(&root, &expected1),
        Err(PackagingError::InterruptedArtifact(_))
    ));
    fs::remove_dir(root.join(".staging")).expect("cleanup staging");
    assert!(qualify_installed_candidate(&root, &expected1).is_ok());

    // 2. Non-committed install state phase is refused as interrupted.
    let state_path = root.join(INSTALL_STATE_FILE);
    let saved_state = fs::read(&state_path).expect("read state");
    fs::write(
        &state_path,
        b"{\n  \"candidate_version\": \"0.4.16-pilot.1\",\n  \"phase\": \"staging\",\n  \"schema\": 1\n}\n",
    )
    .expect("write interrupted state");
    assert!(matches!(
        qualify_installed_candidate(&root, &expected1),
        Err(PackagingError::InterruptedArtifact(_))
    ));
    fs::write(&state_path, &saved_state).expect("restore state");

    // 3. Corrupted (1-byte-flipped) runtime binary is refused with HashMismatch.
    let bin_path = root.join("current/bin/blender");
    let mut corrupted = bin1.clone();
    corrupted[0] ^= 0xff;
    fs::write(&bin_path, &corrupted).expect("corrupt binary");
    assert!(matches!(
        qualify_installed_candidate(&root, &expected1),
        Err(PackagingError::HashMismatch { .. })
    ));
    fs::write(&bin_path, &bin1).expect("restore binary");

    // 4. Missing snapshot SDK marker or provenance file is refused with MissingArtifact.
    let prov_path = root.join("current").join(RUNTIME_PROVENANCE_FILE);
    let saved_prov = fs::read(&prov_path).expect("read prov");
    fs::remove_file(&prov_path).expect("remove prov");
    assert!(matches!(
        qualify_installed_candidate(&root, &expected1),
        Err(PackagingError::MissingArtifact(_))
    ));
    fs::write(&prov_path, &saved_prov).expect("restore prov");

    let sdk_marker_path = root.join("current/sdk").join(SDK_MARKER_FILE);
    let saved_sdk_marker = fs::read(&sdk_marker_path).expect("read sdk marker");
    fs::remove_file(&sdk_marker_path).expect("remove sdk marker");
    assert!(matches!(
        qualify_installed_candidate(&root, &expected1),
        Err(PackagingError::MissingArtifact(_))
    ));
    fs::write(&sdk_marker_path, &saved_sdk_marker).expect("restore sdk marker");

    // 5. Failed upgrade with bad v2 payload leaves v1 completely intact and still GREEN.
    let rev2 = "5".repeat(40);
    let (bin2, sdk2, expected2, mut bad_record2) = make_fixture(
        "0.4.16-pilot.2",
        &rev2,
        1_760_000_021,
        &prov.aggregate_sha256,
    );
    bad_record2.runtime_binary_sha256 = "0".repeat(64);
    assert!(matches!(
        upgrade_candidate(
            &root,
            &CandidatePayload {
                record: bad_record2,
                runtime_binary: &bin2,
                snapshot_sdk_module: &sdk2,
            },
            &expected2,
        ),
        Err(PackagingError::HashMismatch { .. })
    ));
    let still_v1 = qualify_installed_candidate(&root, &expected1).expect("v1 must remain intact");
    assert_eq!(still_v1.candidate_version, "0.4.16-pilot.1");

    // 6. Uninstall refuses an unmanaged directory and leaves user files untouched.
    let unmanaged = scratch.path().join("owner-user-dir");
    fs::create_dir_all(&unmanaged).expect("create unmanaged dir");
    let user_file = unmanaged.join("important.3dm");
    fs::write(&user_file, b"user document").expect("write user file");
    assert!(matches!(
        uninstall_candidate(&unmanaged),
        Err(PackagingError::AbsentArtifact(_))
    ));
    assert_eq!(
        fs::read(&user_file).expect("user file preserved"),
        b"user document"
    );
}

#[test]
fn cli_verify_source_succeeds_against_live_repo() {
    let exe = env!("CARGO_BIN_EXE_narwhal-runtime-packaging");
    let output = Command::new(exe)
        .args(["verify-source", "--repo-root"])
        .arg(repo_root())
        .output()
        .expect("run narwhal-runtime-packaging verify-source");
    assert!(
        output.status.success(),
        "verify-source failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("verify-source OK:"));
    assert!(stdout.contains("patch_inputs=46"));
    assert!(stdout.contains("symbols=51"));
    assert!(stdout.contains("abi=1"));
}

#[cfg(unix)]
#[test]
fn staged_runtime_binary_is_executable_after_install_and_upgrade() {
    use std::os::unix::fs::PermissionsExt;
    let repo = repo_root();
    let prov = compute_patch_provenance(&repo).expect("patch provenance");
    let scratch = TempDir::new("exec-bits");
    let root = scratch.path().join("candidate");
    let mode = |root: &Path| {
        fs::metadata(root.join("current/bin/blender"))
            .expect("installed binary")
            .permissions()
            .mode()
    };

    let (bin1, sdk1, expected1, record1) = make_fixture(
        "0.4.16-pilot.1",
        &"6".repeat(40),
        1_760_000_030,
        &prov.aggregate_sha256,
    );
    install_candidate(
        &root,
        &CandidatePayload {
            record: record1,
            runtime_binary: &bin1,
            snapshot_sdk_module: &sdk1,
        },
        &expected1,
    )
    .expect("install v1");
    assert_eq!(
        mode(&root) & 0o111,
        0o111,
        "installed runtime must be executable"
    );

    let (bin2, sdk2, expected2, record2) = make_fixture(
        "0.4.16-pilot.2",
        &"7".repeat(40),
        1_760_000_031,
        &prov.aggregate_sha256,
    );
    upgrade_candidate(
        &root,
        &CandidatePayload {
            record: record2,
            runtime_binary: &bin2,
            snapshot_sdk_module: &sdk2,
        },
        &expected2,
    )
    .expect("upgrade to v2");
    assert_eq!(
        mode(&root) & 0o111,
        0o111,
        "upgraded runtime must be executable"
    );
}

#[test]
fn upgrade_that_fails_qualification_restores_previous_install_from_backup() {
    let repo = repo_root();
    let prov = compute_patch_provenance(&repo).expect("patch provenance");
    let scratch = TempDir::new("upgrade-rollback");
    let root = scratch.path().join("candidate");

    let (bin1, sdk1, expected1, record1) = make_fixture(
        "0.4.16-pilot.1",
        &"8".repeat(40),
        1_760_000_040,
        &prov.aggregate_sha256,
    );
    install_candidate(
        &root,
        &CandidatePayload {
            record: record1,
            runtime_binary: &bin1,
            snapshot_sdk_module: &sdk1,
        },
        &expected1,
    )
    .expect("install v1");
    let v1_binary = fs::read(root.join("current/bin/blender")).expect("v1 binary");

    // A valid v2 payload whose promoted tree then fails qualification (a forbidden
    // development marker appears in it), which payload validation cannot see.
    let (bin2, sdk2, expected2, record2) = make_fixture(
        "0.4.16-pilot.2",
        &"9".repeat(40),
        1_760_000_041,
        &prov.aggregate_sha256,
    );
    let result = upgrade_candidate_with_hook(
        &root,
        &CandidatePayload {
            record: record2,
            runtime_binary: &bin2,
            snapshot_sdk_module: &sdk2,
        },
        &expected2,
        |current| fs::write(current.join(FORBIDDEN_DEV_MARKERS[0]), b"{}").expect("marker"),
    );
    assert!(
        matches!(result, Err(PackagingError::IncompatibleArtifact(_))),
        "{result:?}"
    );

    assert!(
        !root.join(".backup").exists(),
        "backup must be restored, not left behind"
    );
    assert!(
        !root.join(".staging").exists(),
        "failed tree must be cleaned up"
    );
    assert_eq!(
        fs::read(root.join("current/bin/blender")).expect("restored binary"),
        v1_binary
    );
    let report = qualify_installed_candidate(&root, &expected1).expect("v1 must be restored");
    assert_eq!(report.candidate_version, "0.4.16-pilot.1");
}

#[test]
fn required_exports_are_exactly_what_the_runtime_patch_exports() {
    let patch = fs::read_to_string(repo_root().join("blender_patches/apply_host_core.rs"))
        .expect("read apply_host_core.rs");
    let cmake = patch.split("\"#;").next().expect("CMake text");
    let mut exports: Vec<&str> = cmake
        .split("LINKER:--export-dynamic-symbol=")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    let service = patch
        .split_once("const SERVICE_EXPORTS: [&str; ")
        .and_then(|(_, rest)| rest.split_once("] = ["))
        .and_then(|(_, rest)| rest.split_once("];"))
        .expect("SERVICE_EXPORTS")
        .0;
    exports.extend(service.split('"').skip(1).step_by(2));
    exports.sort_unstable();
    assert_eq!(exports, REQUIRED_RUNTIME_EXPORTS.to_vec());
}

#[test]
fn only_defined_visible_functions_count_as_exports() {
    let file = synthetic_elf(&[
        ("global", GLOBAL_FUNCTION, 0, 1),
        ("weak", 0x22, 0, 1),
        ("protected", GLOBAL_FUNCTION, 3, 1),
        ("imported", GLOBAL_FUNCTION, 0, 0),
        ("local", 0x02, 0, 1),
        ("data", 0x11, 0, 1),
        ("hidden", GLOBAL_FUNCTION, 2, 1),
    ]);
    let found: Vec<String> = exported_functions(&file)
        .expect("exports")
        .into_iter()
        .collect();
    assert_eq!(found, ["global", "protected", "weak"]);

    for (what, offset, value) in [
        ("magic", 0, 0_u8),
        ("32-bit", 4, 1),
        ("big-endian", 5, 2),
        ("object file", 16, 1),
        ("other machine", 18, 183),
        ("no sections", 60, 0),
    ] {
        let mut bad = file.clone();
        bad[offset] = value;
        assert!(exported_functions(&bad).is_err(), "{what}");
    }
    for len in 0..file.len() {
        assert!(exported_functions(&file[..len]).is_err(), "cut at {len}");
    }
}

/// Files this crate did not write: the C library exports `getpid`; this test imports it at most.
#[cfg(target_os = "linux")]
#[test]
fn reads_a_real_shared_library() {
    let maps = fs::read_to_string("/proc/self/maps").expect("maps");
    let libc = maps
        .lines()
        .filter_map(|line| line.split_whitespace().nth(5))
        .find(|path| path.contains("/libc.so") || path.contains("/libc-"))
        .expect("libc is mapped");
    let exports = exported_functions(&fs::read(libc).expect("read libc")).expect("libc exports");
    assert!(exports.contains("getpid") && exports.contains("malloc"));
    let own = fs::read("/proc/self/exe").expect("read this test");
    assert!(!exported_functions(&own)
        .expect("own exports")
        .contains("malloc"));
}

#[test]
fn a_runtime_without_a_required_export_is_refused_before_anything_is_installed() {
    let prov = compute_patch_provenance(&repo_root()).expect("patch provenance");
    for missing in REQUIRED_RUNTIME_EXPORTS {
        let scratch = TempDir::new("missing-export");
        let root = scratch.path().join("candidate");
        let (_, sdk, expected, mut record) = make_fixture(
            "0.4.16-pilot.1",
            &"a".repeat(40),
            1_760_000_050,
            &prov.aggregate_sha256,
        );
        // The name is still in the file, as an import: a text search would accept it.
        let symbols: Vec<Symbol<'_>> = runtime_exports()
            .into_iter()
            .map(|(name, info, visibility, section)| {
                (
                    name,
                    info,
                    visibility,
                    if name == missing { 0 } else { section },
                )
            })
            .collect();
        let binary = runtime_binary_with(&symbols, "0.4.16-pilot.1");
        record.runtime_binary_sha256 = sha256_hex(&binary);
        record.runtime_binary_size = binary.len() as u64;
        let error = install_candidate(
            &root,
            &CandidatePayload {
                record,
                runtime_binary: &binary,
                snapshot_sdk_module: &sdk,
            },
            &expected,
        )
        .expect_err("a missing export must be refused");
        assert!(
            error
                .to_string()
                .contains(&format!("does not export {missing}")),
            "{error}"
        );
        assert!(!root.exists(), "nothing may be installed");
    }
}

#[test]
fn the_launch_probe_accepts_only_this_abi_version() {
    let ok = "Blender 5.2.2\n\nNARWHAL_RUNTIME_PROBE 1 2\nBlender quit\n";
    assert_eq!(
        check_probe_output(ok).expect("probe"),
        HOST_CORE_ABI_VERSION
    );
    for bad in [
        "Blender quit\n",
        "NARWHAL_RUNTIME_PROBE 2 1\n", // the runtime has the next ABI version
        "NARWHAL_RUNTIME_PROBE 2 2\n",
        "NARWHAL_RUNTIME_PROBE 1\n",
        "NARWHAL_RUNTIME_PROBE 1 2\nNARWHAL_RUNTIME_PROBE 1 2\n",
    ] {
        assert!(check_probe_output(bad).is_err(), "{bad:?}");
    }
}

/// Installs a real build's executable and launches the installed copy. Needs the runtime tree
/// of `scripts/build_blender_linux.sh`: `NARWHAL_RUNTIME_TREE=<tree> cargo test -- --ignored`.
/// The snapshot SDK module is still a fixture; nothing here imports it.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs NARWHAL_RUNTIME_TREE, a built Linux runtime"]
fn an_installed_real_runtime_launches_and_reports_this_abi() {
    use narwhal_runtime_packaging::launch::launch_installed_candidate;

    let tree =
        PathBuf::from(std::env::var_os("NARWHAL_RUNTIME_TREE").expect("NARWHAL_RUNTIME_TREE"));
    let prov = compute_patch_provenance(&repo_root()).expect("patch provenance");
    let scratch = TempDir::new("real-launch");
    let root = scratch.path().join("candidate");
    let (_, sdk, expected, mut record) = make_fixture(
        "0.4.16-pilot.1",
        &"b".repeat(40),
        1_760_000_060,
        &prov.aggregate_sha256,
    );
    let binary = fs::read(tree.join("blender")).expect("built runtime executable");
    record.runtime_binary_sha256 = sha256_hex(&binary);
    record.runtime_binary_size = binary.len() as u64;
    install_candidate(
        &root,
        &CandidatePayload {
            record,
            runtime_binary: &binary,
            snapshot_sdk_module: &sdk,
        },
        &expected,
    )
    .expect("install the real runtime");
    let abi = launch_installed_candidate(&root, &tree, &expected).expect("launch");
    assert_eq!(abi, HOST_CORE_ABI_VERSION);
}
