//! Integration tests for `narwhal_source_tools::fetch_locked` and the `fetch-locked` CLI.
//!
//! Covers every `self_check` assertion, lock validation rule, crafted tar archive traversal/link/device
//! refusal, hash mismatch partial-download cleanup, redirect policy, offline mode, and CLI guards.

use narwhal_source_tools::fetch_locked::{
    download_with_redirect_policy, extract_locked_archive, fetch_artifact_with, load_lock,
    normalized_archive_path, parse_extract_specs, repo_root, self_check, sha256_file,
    validate_tar_stream, Artifact, HopOutcome, ARTIFACT_MARKER_NAME, DEFAULT_LOCK_REL,
    DEV_LOCK_REL,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-fetch-locked-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Build a single 512-byte POSIX ustar tar header + padded payload.
fn tar_entry(name: &str, typeflag: u8, linkname: &str, payload: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    let name_bytes = name.as_bytes();
    assert!(name_bytes.len() <= 100, "use PAX/GNU helper for >100 bytes");
    header[..name_bytes.len()].copy_from_slice(name_bytes);

    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_octal = format!("{:011o}\0", payload.len());
    header[124..136].copy_from_slice(size_octal.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = typeflag;

    let link_bytes = linkname.as_bytes();
    assert!(link_bytes.len() <= 100);
    header[157..157 + link_bytes.len()].copy_from_slice(link_bytes);

    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");

    let checksum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    let chk = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(chk.as_bytes());

    let mut out = Vec::with_capacity(512 + payload.len().div_ceil(512) * 512);
    out.extend_from_slice(&header);
    out.extend_from_slice(payload);
    let rem = payload.len() % 512;
    if rem != 0 {
        out.resize(out.len() + (512 - rem), 0);
    }
    out
}

fn finish_tar(mut data: Vec<u8>) -> Vec<u8> {
    data.extend_from_slice(&[0u8; 1024]);
    data
}

fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let suffix = format!(" {key}={value}\n");
    let mut total = suffix.len() + 1;
    loop {
        let len_str = total.to_string();
        if len_str.len() + suffix.len() == total {
            return format!("{len_str}{suffix}").into_bytes();
        }
        total = len_str.len() + suffix.len();
    }
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_narwhal-source-tools")
}

#[test]
fn self_check_accepts_committed_locks() {
    let root = repo_root().unwrap();
    self_check(&root, None, None).unwrap();

    let output = Command::new(bin())
        .args(["fetch-locked", "--self-check"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("fetch-locked self-check: OK"));
}

#[test]
fn self_check_refuses_changed_default_lock_pins() {
    let root = repo_root().unwrap();
    let scratch = Scratch::new("default-pin");
    let base: Value =
        serde_json::from_str(&fs::read_to_string(root.join(DEFAULT_LOCK_REL)).unwrap()).unwrap();

    // 1. A retired Blender runtime / Python / SDK section is refused by name.
    for (key, value) in [
        ("runtime", json!({"flavor": "official-blender-runtime"})),
        ("python", json!({"abi": "cp313"})),
        ("sdk_source", json!("stock-unpatched-baseline")),
        ("sdk_module_sha256", json!("0".repeat(64))),
    ] {
        let mut retired = base.clone();
        retired[key] = value;
        let p = scratch.path().join(format!("retired-{key}.json"));
        fs::write(&p, serde_json::to_string(&retired).unwrap()).unwrap();
        let err = self_check(&root, Some(&p), None).unwrap_err();
        assert!(err.contains(&format!("retired `{key}` section")), "{err}");
    }
    // A retired wheel or runtime artifact is not part of the required set.
    let mut wheel = base.clone();
    wheel["artifacts"].as_array_mut().unwrap().push(json!({
        "id": "cadquery-ocp-novtk", "kind": "wheel", "version": "8.0.1.0.0",
        "filename": "cadquery_ocp_novtk-8.0.1.0.0-cp313-cp313-manylinux_2_28_x86_64.whl",
        "url": "https://files.pythonhosted.org/packages/x/cadquery_ocp_novtk-8.0.1.0.0-cp313-cp313-manylinux_2_28_x86_64.whl",
        "sha256": "1".repeat(64)}));
    let p = scratch.path().join("retired-wheel.json");
    fs::write(&p, serde_json::to_string(&wheel).unwrap()).unwrap();
    let err = self_check(&root, Some(&p), None).unwrap_err();
    assert!(err.contains("lock artifact ids differ"), "{err}");

    // 2. Missing required artifact id
    let mut missing_id = base.clone();
    missing_id["artifacts"].as_array_mut().unwrap().pop();
    let p = scratch.path().join("missing-id.json");
    fs::write(&p, serde_json::to_string(&missing_id).unwrap()).unwrap();
    let err = self_check(&root, Some(&p), None).unwrap_err();
    assert!(err.contains("lock artifact ids differ"), "{err}");

    // 3. Mutated SHA-256
    let mut bad_sha = base.clone();
    bad_sha["artifacts"][0]["sha256"] = json!("0".repeat(64));
    let p = scratch.path().join("bad-sha.json");
    fs::write(&p, serde_json::to_string(&bad_sha).unwrap()).unwrap();
    let err = self_check(&root, Some(&p), None).unwrap_err();
    assert!(err.contains("lock URL or SHA-256 changed"), "{err}");

    // 4. Mutated redirect host policy on appimagetool
    let mut bad_redir = base.clone();
    bad_redir["artifacts"][0]["allowed_redirect_hosts"] = json!(["example.org"]);
    let p = scratch.path().join("bad-redir.json");
    fs::write(&p, serde_json::to_string(&bad_redir).unwrap()).unwrap();
    let err = self_check(&root, Some(&p), None).unwrap_err();
    assert!(err.contains("redirect host policy changed"), "{err}");
}

#[test]
fn self_check_refuses_changed_dev_lock_pins() {
    let root = repo_root().unwrap();
    let scratch = Scratch::new("dev-pin");
    let base: Value =
        serde_json::from_str(&fs::read_to_string(root.join(DEV_LOCK_REL)).unwrap()).unwrap();

    // 1. Mutated development pin SHA-256 (mirrors spike/test_dev_setup.py)
    let mut bad_sha = base.clone();
    bad_sha["artifacts"][0]["sha256"] = json!("0".repeat(64));
    let p = scratch.path().join("dev-bad-sha.json");
    fs::write(&p, serde_json::to_string(&bad_sha).unwrap()).unwrap();
    let err = self_check(&root, None, Some(&p)).unwrap_err();
    assert!(
        err.contains("development lock URL or SHA-256 changed"),
        "{err}"
    );

    // Also via CLI `--self-check --dev-lock`
    let output = Command::new(bin())
        .args(["fetch-locked", "--self-check", "--dev-lock"])
        .arg(&p)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("development lock URL or SHA-256 changed")
    );

    // 2. Mutated development purpose
    let mut bad_purpose = base.clone();
    bad_purpose["purpose"] = json!("release");
    let p = scratch.path().join("dev-bad-purpose.json");
    fs::write(&p, serde_json::to_string(&bad_purpose).unwrap()).unwrap();
    let err = self_check(&root, None, Some(&p)).unwrap_err();
    assert!(err.contains("must stay development-only"), "{err}");

    // 3. Missing development artifact id
    let mut missing_dev = base;
    missing_dev["artifacts"].as_array_mut().unwrap().pop();
    let p = scratch.path().join("dev-missing-id.json");
    fs::write(&p, serde_json::to_string(&missing_dev).unwrap()).unwrap();
    let err = self_check(&root, None, Some(&p)).unwrap_err();
    assert!(err.contains("development lock ids differ"), "{err}");
}

#[test]
fn load_lock_validation_refusals() {
    let scratch = Scratch::new("load-lock");
    let valid_sha = "a".repeat(64);
    let make_valid = || {
        json!({
            "schema": 1,
            "product": "Narwhal 3D",
            "platform": "linux-x86_64",
            "artifacts": [
                {
                    "id": "demo-wheel",
                    "kind": "wheel",
                    "version": "1.2.3",
                    "filename": "demo-1.2.3-py3-none-any.whl",
                    "url": "https://files.pythonhosted.org/packages/demo-1.2.3-py3-none-any.whl",
                    "sha256": valid_sha
                }
            ]
        })
    };

    let check_err = |name: &str, val: Value, needle: &str| {
        let p = scratch.path().join(format!("{name}.json"));
        fs::write(&p, serde_json::to_string(&val).unwrap()).unwrap();
        let err = load_lock(&p).unwrap_err();
        assert!(
            err.contains(needle),
            "case {name}: expected {needle:?} in {err:?}"
        );
    };

    // Valid lock loads cleanly
    let valid_path = scratch.path().join("valid.json");
    fs::write(&valid_path, serde_json::to_string(&make_valid()).unwrap()).unwrap();
    assert_eq!(load_lock(&valid_path).unwrap().by_id.len(), 1);

    // Schema
    let mut v = make_valid();
    v["schema"] = json!(2);
    check_err("schema", v, "unsupported lock schema");

    // Product
    let mut v = make_valid();
    v["product"] = json!("Other");
    check_err("product", v, "lock product");

    // Platform
    let mut v = make_valid();
    v["platform"] = json!("win32");
    check_err("platform", v, "lock platform");

    // Empty artifacts
    let mut v = make_valid();
    v["artifacts"] = json!([]);
    check_err("empty-artifacts", v, "non-empty artifacts list");

    // Bad id
    let mut v = make_valid();
    v["artifacts"][0]["id"] = json!("Bad_ID");
    check_err("bad-id", v, "invalid id");

    // Duplicate id
    let mut v = make_valid();
    let clone = v["artifacts"][0].clone();
    v["artifacts"].as_array_mut().unwrap().push(clone);
    check_err("dup-id", v, "duplicate artifact id");

    // Bad filename with slash
    let mut v = make_valid();
    v["artifacts"][0]["filename"] = json!("sub/demo-1.2.3-py3-none-any.whl");
    check_err("bad-filename", v, "invalid filename");

    // Non-HTTPS URL
    let mut v = make_valid();
    v["artifacts"][0]["url"] = json!("http://example.org/demo-1.2.3-py3-none-any.whl");
    check_err("http-url", v, "HTTPS URL");

    // Query string in URL
    let mut v = make_valid();
    v["artifacts"][0]["url"] = json!("https://example.org/demo-1.2.3-py3-none-any.whl?token=1");
    check_err("query-url", v, "HTTPS URL");

    // Fragment in URL
    let mut v = make_valid();
    v["artifacts"][0]["url"] = json!("https://example.org/demo-1.2.3-py3-none-any.whl#frag");
    check_err("frag-url", v, "HTTPS URL");

    // URL filename mismatch
    let mut v = make_valid();
    v["artifacts"][0]["url"] = json!("https://example.org/other-1.2.3.whl");
    check_err("url-mismatch", v, "URL filename does not match");

    // Missing version in filename and URL path
    let mut v = make_valid();
    v["artifacts"][0]["version"] = json!("9.9.9");
    check_err("missing-version", v, "version is absent");

    // Bad SHA-256
    let mut v = make_valid();
    v["artifacts"][0]["sha256"] = json!("ABCD");
    check_err("bad-sha", v, "invalid SHA-256");

    // Unsupported kind
    let mut v = make_valid();
    v["artifacts"][0]["kind"] = json!("zip");
    check_err("bad-kind", v, "unsupported kind");

    // Non-appimage with redirect hosts
    let mut v = make_valid();
    v["artifacts"][0]["allowed_redirect_hosts"] = json!(["cdn.example.org"]);
    check_err("wheel-redir", v, "only locked AppImage artifacts");

    // AppImage without executable: true
    let mut v = make_valid();
    v["artifacts"][0]["kind"] = json!("appimage");
    check_err("appimage-exec", v, "must be marked executable");

    // tar.xz without archive_root
    let mut v = make_valid();
    v["artifacts"][0]["kind"] = json!("tar.xz");
    check_err("tar-root", v, "invalid archive_root");
}

#[test]
fn normalized_archive_path_cases() {
    assert_eq!(
        normalized_archive_path("root/bin/tool", "").unwrap(),
        "root/bin/tool"
    );
    assert_eq!(
        normalized_archive_path("root/a/../bin/tool", "").unwrap(),
        "root/bin/tool"
    );
    assert_eq!(
        normalized_archive_path("../lib/mod.so", "root/bin").unwrap(),
        "root/lib/mod.so"
    );
    for unsafe_path in [
        "",
        ".",
        "..",
        "../escape",
        "/absolute",
        "root/../../escape",
        "root\\escape",
    ] {
        assert!(
            normalized_archive_path(unsafe_path, "").is_err(),
            "expected refusal for {unsafe_path:?}"
        );
    }
    assert_eq!(
        normalized_archive_path("../../escape", "root/bin").unwrap(),
        "escape"
    );
    assert!(normalized_archive_path("../../../escape", "root/bin").is_err());
    assert!(normalized_archive_path("/etc/passwd", "root/bin").is_err());
}

#[test]
fn validate_tar_members_accepts_safe_and_refuses_malicious_archives() {
    // Safe archive: directory, regular file, internal symlink, internal hardlink
    let mut safe = Vec::new();
    safe.extend(tar_entry("pkg/", b'5', "", b""));
    safe.extend(tar_entry("pkg/lib/core.so", b'0', "", b"ELF"));
    safe.extend(tar_entry("pkg/bin/sym", b'2', "../lib/core.so", b""));
    safe.extend(tar_entry("pkg/bin/hard", b'1', "pkg/lib/core.so", b""));
    let members = validate_tar_stream(Cursor::new(finish_tar(safe)), "pkg").unwrap();
    assert_eq!(members.len(), 4);

    // 1. Absolute path
    let abs = finish_tar(tar_entry("/etc/passwd", b'0', "", b"x"));
    let err = validate_tar_stream(Cursor::new(abs), "pkg").unwrap_err();
    assert!(err.contains("absolute archive path"), "{err}");

    // 2. Parent traversal
    let trav = finish_tar(tar_entry("pkg/../../escape", b'0', "", b"x"));
    let err = validate_tar_stream(Cursor::new(trav), "pkg").unwrap_err();
    assert!(err.contains("escaping archive path"), "{err}");

    // 3. Backslash path
    let bslash = finish_tar(tar_entry("pkg\\escape", b'0', "", b"x"));
    let err = validate_tar_stream(Cursor::new(bslash), "pkg").unwrap_err();
    assert!(err.contains("unsafe archive path"), "{err}");

    // 4. Wrong top-level directory
    let wrong_root = finish_tar(tar_entry("other/file.txt", b'0', "", b"x"));
    let err = validate_tar_stream(Cursor::new(wrong_root), "pkg").unwrap_err();
    assert!(err.contains("outside locked root"), "{err}");

    // 5. Special devices: char, block, fifo
    for (label, flag) in [("char", b'3'), ("block", b'4'), ("fifo", b'6')] {
        let dev = finish_tar(tar_entry("pkg/devnode", flag, "", b""));
        let err = validate_tar_stream(Cursor::new(dev), "pkg").unwrap_err();
        assert!(
            err.contains("special device entry"),
            "{label}: unexpected err {err}"
        );
    }

    // 6. Symlink escaping locked root (relative and absolute)
    let sym_rel = finish_tar(tar_entry("pkg/bin/s", b'2', "../../outside", b""));
    let err = validate_tar_stream(Cursor::new(sym_rel), "pkg").unwrap_err();
    assert!(
        err.contains("escaping archive path") || err.contains("symlink escapes"),
        "{err}"
    );

    let sym_other = finish_tar(tar_entry("pkg/bin/s", b'2', "../../other/file", b""));
    let err = validate_tar_stream(Cursor::new(sym_other), "pkg").unwrap_err();
    assert!(err.contains("symlink escapes locked root"), "{err}");

    let sym_abs = finish_tar(tar_entry("pkg/bin/s", b'2', "/etc/passwd", b""));
    let err = validate_tar_stream(Cursor::new(sym_abs), "pkg").unwrap_err();
    assert!(err.contains("absolute archive path"), "{err}");

    // 7. Hardlink escaping locked root
    let hard_other = finish_tar(tar_entry("pkg/bin/h", b'1', "other/file", b""));
    let err = validate_tar_stream(Cursor::new(hard_other), "pkg").unwrap_err();
    assert!(err.contains("hard link escapes locked root"), "{err}");

    let hard_trav = finish_tar(tar_entry("pkg/bin/h", b'1', "../escape", b""));
    let err = validate_tar_stream(Cursor::new(hard_trav), "pkg").unwrap_err();
    assert!(err.contains("escaping archive path"), "{err}");

    // 8. PAX extended header overriding path to traversal
    let pax_payload = pax_record("path", "../pax-escape");
    let mut pax_tar = Vec::new();
    pax_tar.extend(tar_entry("PaxHeaders/file", b'x', "", &pax_payload));
    pax_tar.extend(tar_entry("pkg/innocent", b'0', "", b"x"));
    let err = validate_tar_stream(Cursor::new(finish_tar(pax_tar)), "pkg").unwrap_err();
    assert!(err.contains("escaping archive path"), "{err}");

    // 9. GNU longname overriding path to wrong root
    let mut gnu_tar = Vec::new();
    gnu_tar.extend(tar_entry("././@LongLink", b'L', "", b"evil/long-name\0"));
    gnu_tar.extend(tar_entry("pkg/innocent", b'0', "", b"x"));
    let err = validate_tar_stream(Cursor::new(finish_tar(gnu_tar)), "pkg").unwrap_err();
    assert!(err.contains("outside locked root"), "{err}");

    // 10. Corrupt header checksum
    let mut bad_chk = finish_tar(tar_entry("pkg/file", b'0', "", b"ok"));
    bad_chk[0] ^= 0xff;
    let err = validate_tar_stream(Cursor::new(bad_chk), "pkg").unwrap_err();
    assert!(err.contains("checksum mismatch"), "{err}");
}

#[test]
fn fetch_artifact_offline_hash_mismatch_and_redirect_contracts() {
    let scratch = Scratch::new("fetch-contracts");
    let cache = scratch.path().join("cache");
    let payload = b"verified-locked-artifact-bytes";
    let artifact = Artifact {
        id: "demo-app".to_string(),
        kind: "appimage".to_string(),
        version: "1.0.0".to_string(),
        filename: "demo-1.0.0.AppImage".to_string(),
        url: "https://github.com/example/demo/releases/download/1.0.0/demo-1.0.0.AppImage"
            .to_string(),
        sha256: sha256_hex(payload),
        executable: true,
        allowed_redirect_hosts: vec!["release-assets.githubusercontent.com".to_string()],
        archive_root: None,
    };

    // 1. Offline mode with empty cache refuses and never invokes downloader
    let called = AtomicBool::new(false);
    let err = fetch_artifact_with(&artifact, &cache, true, |_, _| {
        called.store(true, Ordering::SeqCst);
        Ok(artifact.url.clone())
    })
    .unwrap_err();
    assert!(err.contains("is not cached"), "{err}");
    assert!(
        !called.load(Ordering::SeqCst),
        "offline mode must never fetch"
    );

    // 2. Hash mismatch refuses and deletes partial `.part` file
    let err = fetch_artifact_with(&artifact, &cache, false, |url, tmp| {
        fs::write(tmp, b"wrong-bytes").unwrap();
        Ok(url.to_string())
    })
    .unwrap_err();
    assert!(err.contains("has SHA-256"), "{err}");
    assert!(!cache.join(&artifact.filename).exists());
    let leftovers: Vec<_> = fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        leftovers.is_empty(),
        "partial download must be removed: {leftovers:?}"
    );

    // 3. Disallowed redirect host refuses and removes partial file
    let err = fetch_artifact_with(&artifact, &cache, false, |_, tmp| {
        fs::write(tmp, payload).unwrap();
        Ok("https://evil.example/demo-1.0.0.AppImage".to_string())
    })
    .unwrap_err();
    assert!(err.contains("redirected to a non-locked host"), "{err}");
    assert!(!cache.join(&artifact.filename).exists());

    // 4. HTTP downgrade redirect refuses
    let err = fetch_artifact_with(&artifact, &cache, false, |_, tmp| {
        fs::write(tmp, payload).unwrap();
        Ok("http://release-assets.githubusercontent.com/demo-1.0.0.AppImage".to_string())
    })
    .unwrap_err();
    assert!(err.contains("redirected to a non-locked host"), "{err}");

    // 5. Allowed redirect host succeeds and installs verified file
    let installed = fetch_artifact_with(&artifact, &cache, false, |_, tmp| {
        fs::write(tmp, payload).unwrap();
        Ok("https://release-assets.githubusercontent.com/dl/demo-1.0.0.AppImage".to_string())
    })
    .unwrap();
    assert_eq!(installed, cache.join(&artifact.filename));
    assert_eq!(sha256_file(&installed).unwrap(), artifact.sha256);

    // 6. Offline mode with valid cached file succeeds without calling downloader
    let called = AtomicBool::new(false);
    let hit = fetch_artifact_with(&artifact, &cache, true, |_, _| {
        called.store(true, Ordering::SeqCst);
        Ok(artifact.url.clone())
    })
    .unwrap();
    assert_eq!(hit, installed);
    assert!(!called.load(Ordering::SeqCst));

    // 7. Offline mode with corrupted cache refuses without deleting or fetching
    fs::write(&installed, b"corrupted").unwrap();
    let err = fetch_artifact_with(&artifact, &cache, true, |_, _| {
        called.store(true, Ordering::SeqCst);
        Ok(artifact.url.clone())
    })
    .unwrap_err();
    assert!(err.contains("offline mode cannot replace it"), "{err}");
    assert!(!called.load(Ordering::SeqCst));

    // 8. Online mode replaces corrupted cache cleanly
    let replaced = fetch_artifact_with(&artifact, &cache, false, |url, tmp| {
        fs::write(tmp, payload).unwrap();
        Ok(url.to_string())
    })
    .unwrap();
    assert_eq!(sha256_file(&replaced).unwrap(), artifact.sha256);
}

#[test]
fn parse_extract_specs_and_provenance_checks() {
    let scratch = Scratch::new("extract-specs");
    let dest = scratch.path().join("dest");
    let specs = parse_extract_specs(&[format!("demo-tar={}", dest.display())]).unwrap();
    assert_eq!(specs.get("demo-tar"), Some(&dest));

    assert!(parse_extract_specs(&["no-equals".to_string()]).is_err());
    assert!(parse_extract_specs(&["=missing-id".to_string()]).is_err());
    assert!(parse_extract_specs(&["missing-dest=".to_string()]).is_err());
    assert!(parse_extract_specs(&["a=/tmp/1".to_string(), "a=/tmp/2".to_string(),]).is_err());

    let artifact = Artifact {
        id: "demo-tar".to_string(),
        kind: "tar.xz".to_string(),
        version: "1.0".to_string(),
        filename: "demo-1.0.tar.xz".to_string(),
        url: "https://example.org/demo-1.0.tar.xz".to_string(),
        sha256: "b".repeat(64),
        executable: false,
        allowed_redirect_hosts: vec![],
        archive_root: Some("demo-1.0".to_string()),
    };

    // Existing dir without provenance marker -> refused
    fs::create_dir_all(&dest).unwrap();
    let err = extract_locked_archive(&artifact, Path::new("unused.tar.xz"), &dest).unwrap_err();
    assert!(err.contains("lacks valid provenance"), "{err}");

    // Existing dir with wrong SHA-256 marker -> refused
    fs::write(
        dest.join(ARTIFACT_MARKER_NAME),
        json!({"schema": 1, "artifact_id": "demo-tar", "sha256": "c".repeat(64)}).to_string(),
    )
    .unwrap();
    let err = extract_locked_archive(&artifact, Path::new("unused.tar.xz"), &dest).unwrap_err();
    assert!(err.contains("does not match the current lock"), "{err}");

    // Existing dir with matching marker -> accepted as up-to-date
    fs::write(
        dest.join(ARTIFACT_MARKER_NAME),
        json!({"schema": 1, "artifact_id": "demo-tar", "sha256": "b".repeat(64)}).to_string(),
    )
    .unwrap();
    extract_locked_archive(&artifact, Path::new("unused.tar.xz"), &dest).unwrap();
}

#[test]
fn cli_guards_help_unknown_and_retired_sdk_flags() {
    let scratch = Scratch::new("cli-guards");

    // --help exits 0
    let help = Command::new(bin())
        .args(["fetch-locked", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--self-check"));

    // Unknown artifact id exits 2
    let unknown = Command::new(bin())
        .args(["fetch-locked", "--offline", "nonexistent-id"])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown artifact ids"));

    // The retired rhino3dm artifact and SDK-source flags are unknown (exit 2).
    let retired = Command::new(bin())
        .args(["fetch-locked", "--offline", "rhino3dm"])
        .output()
        .unwrap();
    assert_eq!(retired.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&retired.stderr).contains("unknown artifact ids: rhino3dm"));
    for flag in ["--sdk-source", "--sdk-build", "--sdk-legacy-evidence"] {
        let output = Command::new(bin())
            .args(["fetch-locked", "--offline", flag, "stock"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{flag}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(&format!("unknown argument: {flag}")),
            "{flag}"
        );
    }

    // Offline with empty cache exits 2
    let offline_miss = Command::new(bin())
        .args([
            "fetch-locked",
            "--offline",
            "--cache-dir",
            scratch.path().to_str().unwrap(),
            "appimagetool",
        ])
        .output()
        .unwrap();
    assert_eq!(offline_miss.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&offline_miss.stderr).contains("is not cached"));
}

#[test]
fn adversarial_tar_smuggling_pax_panic_symlink_slash_and_gnu_headers() {
    // 1a. Lone 512-byte zero block followed by a malicious ../escape member must be refused
    let mut smuggled = Vec::new();
    smuggled.extend(tar_entry("pkg/ok.txt", b'0', "", b"ok"));
    smuggled.extend_from_slice(&[0u8; 512]); // lone zero block (NOT two!)
    smuggled.extend(tar_entry("../escape", b'0', "", b"pwn"));
    let err = validate_tar_stream(Cursor::new(finish_tar(smuggled)), "pkg").unwrap_err();
    assert!(err.contains("escaping archive path"), "{err}");

    // 1b. Non-zero trailing data after two zero blocks must be refused
    let mut trailing = finish_tar(tar_entry("pkg/ok.txt", b'0', "", b"ok"));
    trailing.extend_from_slice(b"smuggled-tail");
    let err = validate_tar_stream(Cursor::new(trailing), "pkg").unwrap_err();
    assert!(err.contains("non-zero trailing data"), "{err}");

    // 2. Malformed short PAX record length (e.g. "1 x=y\n") returns Err instead of panicking
    let mut bad_pax = Vec::new();
    bad_pax.extend(tar_entry("PaxHeaders/bad", b'x', "", b"1 x=y\n"));
    bad_pax.extend(tar_entry("pkg/file", b'0', "", b"x"));
    let err = validate_tar_stream(Cursor::new(finish_tar(bad_pax)), "pkg").unwrap_err();
    assert!(err.contains("PAX record length out of bounds"), "{err}");

    // 4. Trailing-slash symlink escape bypass ("pkg/sub/" -> "../outside") must be refused
    let slash_sym = finish_tar(tar_entry("pkg/sub/", b'2', "../outside", b""));
    let err = validate_tar_stream(Cursor::new(slash_sym), "pkg").unwrap_err();
    assert!(err.contains("symlink escapes locked root"), "{err}");

    // 5a. GNU tar ("ustar ") with non-empty bytes in [345..500] (atime/ctime) must ignore prefix
    let mut gnu_hdr = tar_entry("pkg/file.txt", b'0', "", b"hi");
    gnu_hdr[257..263].copy_from_slice(b"ustar ");
    gnu_hdr[263..265].copy_from_slice(b" \0");
    gnu_hdr[345..357].copy_from_slice(b"14567012345\0");
    gnu_hdr[148..156].copy_from_slice(b"        ");
    let checksum: u32 = gnu_hdr[..512].iter().map(|&b| u32::from(b)).sum();
    let chk = format!("{checksum:06o}\0 ");
    gnu_hdr[148..156].copy_from_slice(chk.as_bytes());
    let members = validate_tar_stream(Cursor::new(finish_tar(gnu_hdr)), "pkg").unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].name, "pkg/file.txt");

    // 5b. Base-256 numeric overflow (> u64::MAX) returns Err
    let mut ovf_hdr = tar_entry("pkg/big", b'0', "", b"");
    ovf_hdr[124..136].copy_from_slice(&[
        0x80, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ]);
    ovf_hdr[148..156].copy_from_slice(b"        ");
    let checksum: u32 = ovf_hdr[..512].iter().map(|&b| u32::from(b)).sum();
    let chk = format!("{checksum:06o}\0 ");
    ovf_hdr[148..156].copy_from_slice(chk.as_bytes());
    let err = validate_tar_stream(Cursor::new(finish_tar(ovf_hdr)), "pkg").unwrap_err();
    assert!(err.contains("overflow"), "{err}");

    // 5c. PAX global size does not corrupt subsequent metadata header (x/L)
    let mut pax_meta = Vec::new();
    pax_meta.extend(tar_entry("PaxGlobal", b'g', "", &pax_record("size", "4")));
    pax_meta.extend(tar_entry(
        "PaxNext",
        b'x',
        "",
        &pax_record("path", "pkg/real.txt"),
    ));
    pax_meta.extend(tar_entry("pkg/placeholder", b'0', "", b"1234"));
    let members = validate_tar_stream(Cursor::new(finish_tar(pax_meta)), "pkg").unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].name, "pkg/real.txt");
}

#[test]
fn hop_by_hop_redirect_policy_validates_before_connecting() {
    let scratch = Scratch::new("redirect-hops");
    let dest = scratch.path().join("out.part");
    let artifact = Artifact {
        id: "appimagetool".to_string(),
        kind: "appimage".to_string(),
        version: "1.9.1".to_string(),
        filename: "appimagetool-x86_64.AppImage".to_string(),
        url: "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"
            .to_string(),
        sha256: "a".repeat(64),
        executable: true,
        allowed_redirect_hosts: vec!["release-assets.githubusercontent.com".to_string()],
        archive_root: None,
    };

    // 1. Redirect to disallowed host is refused BEFORE fetch_hop is ever called with evil URL
    let mut visited = Vec::new();
    let err = download_with_redirect_policy(&artifact, &dest, |url, _| {
        visited.push(url.to_string());
        Ok(HopOutcome::Redirect(
            "https://evil.example/payload".to_string(),
        ))
    })
    .unwrap_err();
    assert!(err.contains("redirected to a non-locked host"), "{err}");
    assert_eq!(
        visited,
        vec![artifact.url.clone()],
        "must never connect to disallowed redirect target"
    );

    // 2. Artifact with empty allowed_redirect_hosts refuses any 3xx redirect before connecting
    let mut no_redir = artifact.clone();
    no_redir.allowed_redirect_hosts.clear();
    let mut visited = Vec::new();
    let err = download_with_redirect_policy(&no_redir, &dest, |url, _| {
        visited.push(url.to_string());
        Ok(HopOutcome::Redirect(
            "https://release-assets.githubusercontent.com/dl/file".to_string(),
        ))
    })
    .unwrap_err();
    assert!(err.contains("redirected to a non-locked host"), "{err}");
    assert_eq!(visited, vec![no_redir.url.clone()]);

    // 3. Allowed redirect target is validated and followed
    let mut visited = Vec::new();
    let final_url = download_with_redirect_policy(&artifact, &dest, |url, out| {
        visited.push(url.to_string());
        if url == artifact.url {
            Ok(HopOutcome::Redirect(
                "https://release-assets.githubusercontent.com/dl/appimagetool".to_string(),
            ))
        } else {
            fs::write(out, b"ok").unwrap();
            Ok(HopOutcome::Downloaded)
        }
    })
    .unwrap();
    assert_eq!(
        final_url,
        "https://release-assets.githubusercontent.com/dl/appimagetool"
    );
    assert_eq!(visited.len(), 2);

    // 4. Exceeding MAX_REDIRECT_HOPS is refused
    let err = download_with_redirect_policy(&artifact, &dest, |_, _| {
        Ok(HopOutcome::Redirect(
            "https://release-assets.githubusercontent.com/loop".to_string(),
        ))
    })
    .unwrap_err();
    assert!(err.contains("exceeded maximum redirects"), "{err}");
}
