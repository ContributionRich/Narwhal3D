// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for the reproducible document-core artifact pipeline
//! (ported from spike/test_document_core_artifacts.py).

use narwhal_source_tools::document_core_artifacts as doc;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct TestTempDir(PathBuf);

impl TestTempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("narwhal-doc-core-test-{label}-{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("native dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn copy_crate_without_target(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create crate copy dir");
    for entry in fs::read_dir(src).expect("read crate dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name == "target" || name == ".git" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if entry.file_type().expect("file type").is_dir() {
            copy_crate_without_target(&from, &to);
        } else {
            fs::copy(&from, &to).expect("copy crate file");
        }
    }
}

struct ArtifactFixture {
    root: PathBuf,
    crate_dir: PathBuf,
    paths: BTreeMap<String, PathBuf>,
    sources: Vec<doc::SourceFileRecord>,
    manifest: Value,
}

impl ArtifactFixture {
    fn new(parent: &Path, crate_dir: &Path) -> Self {
        let root = parent.join("document-core");
        fs::create_dir_all(&root).expect("create fixture root");
        let mut paths = BTreeMap::new();
        for spec in doc::PLATFORMS {
            let path = root.join(spec.name).join(spec.filename);
            fs::create_dir_all(path.parent().expect("platform dir")).expect("mkdir platform");
            fs::write(
                &path,
                format!("synthetic {} artifact\n", spec.name).as_bytes(),
            )
            .expect("write synthetic artifact");
            paths.insert(spec.name.to_owned(), path);
        }
        let sources = doc::source_inventory(crate_dir).expect("source inventory");
        let artifacts: Vec<Value> = doc::PLATFORMS
            .iter()
            .map(|spec| Self::record(&paths[spec.name], spec.name))
            .collect();
        let manifest = json!({
            "schema": 1,
            "component": doc::COMPONENT,
            "component_version": doc::COMPONENT_VERSION,
            "protocol": doc::PROTOCOL,
            "rust_toolchain": doc::RUST_TOOLCHAIN,
            "linux_build_image": doc::LINUX_IMAGE,
            "windows_target": doc::platform_spec("windows-x86_64").expect("win spec").target,
            "builds_per_platform": 2,
            "source_date_epoch": 0,
            "source_aggregate_sha256": doc::source_aggregate(&sources),
            "source_files": doc::source_records_to_value(&sources),
            "artifacts": artifacts,
        });
        let fixture = Self {
            root,
            crate_dir: crate_dir.to_path_buf(),
            paths,
            sources,
            manifest,
        };
        fixture.write_manifest();
        fixture
    }

    fn record(path: &Path, platform_name: &str) -> Value {
        let spec = doc::platform_spec(platform_name).expect("platform spec");
        let size = fs::metadata(path).expect("stat").len();
        let sha256 = doc::sha256_file(path).expect("sha256");
        if platform_name == "linux-x86_64" {
            json!({
                "platform": platform_name,
                "target": spec.target,
                "path": format!("{platform_name}/{}", spec.filename),
                "size": size,
                "sha256": sha256,
                "format": "ELF64-x86-64",
                "dependencies": doc::LINUX_DEPENDENCIES,
                "max_glibc": "2.28",
                "build_id": Value::Null,
                "protocol": doc::PROTOCOL,
                "protocol_check": "executed-version-pack-inspect-unpack",
            })
        } else {
            json!({
                "platform": platform_name,
                "target": spec.target,
                "path": format!("{platform_name}/{}", spec.filename),
                "size": size,
                "sha256": sha256,
                "format": "PE32+-x86-64",
                "dependencies": doc::WINDOWS_IMPORTS,
                "coff_timestamp": 0,
                "protocol": doc::PROTOCOL,
                "protocol_check": "inspected-binary-bytes",
            })
        }
    }

    fn write_manifest(&self) {
        let text = serde_json::to_string_pretty(&self.manifest).expect("serialize manifest");
        fs::write(self.root.join(doc::MANIFEST_NAME), format!("{text}\n")).expect("write manifest");
    }

    fn verify(&self) -> Result<Value, String> {
        let mut inspector = |p: &Path, name: &str| Ok(Self::record(p, name));
        doc::verify_directory_with_inspector(&self.root, &self.crate_dir, &mut inspector)
    }
}

#[test]
fn builder_and_verifier_self_checks_are_offline() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let aggregate = doc::verify_self_check(&crate_dir).expect("verify self-check");
    assert_eq!(aggregate.len(), 64);
    doc::build_self_check(&crate_dir).expect("build self-check");

    let exe = env!("CARGO_BIN_EXE_narwhal-source-tools");
    for (args, marker) in [
        (
            &["document-core", "build", "--self-check"][..],
            "document-core build self-check: OK",
        ),
        (
            &["document-core", "verify", "--self-check"][..],
            "document-core verify self-check: OK",
        ),
        (
            &["document-core", "self-check"][..],
            "document-core builder/verifier self-check: OK",
        ),
    ] {
        let output = Command::new(exe)
            .args(args)
            .current_dir(&root)
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .output()
            .expect("run narwhal-source-tools");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{args:?} failed: {combined}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(marker),
            "expected {marker:?} in stdout: {combined}"
        );
    }
}

#[test]
fn registered_gate_runs_all_rust_tests_and_clippy() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("rust-gate");
    let target = tmp.path().join("rust-gate-target");
    let manifest = crate_dir.join("Cargo.toml");

    for (subcommand, extra) in [("test", &[][..]), ("clippy", &["--", "-D", "warnings"][..])] {
        let output = Command::new("cargo")
            .arg(format!("+{}", doc::RUST_TOOLCHAIN))
            .arg(subcommand)
            .args(["--all-targets", "--locked", "--offline", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target)
            .args(extra)
            .current_dir(&root)
            .env("CARGO_INCREMENTAL", "0")
            .env("CARGO_NET_OFFLINE", "true")
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .output()
            .expect("run cargo gate");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success(),
            "cargo {subcommand} failed:\n{combined}"
        );
    }
}

#[test]
fn current_artifact_directory_is_fully_verified_when_present() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let current = root.join("artifacts").join("document-core");
    if current.exists() {
        if current.join(doc::MANIFEST_NAME).is_file() {
            let manifest =
                doc::verify_directory(&current, &crate_dir).expect("verify present artifact dir");
            assert_eq!(manifest["protocol"].as_str(), Some(doc::PROTOCOL));
        } else {
            assert!(doc::verify_directory(&current, &crate_dir).is_err());
        }
    }
}

#[test]
fn valid_manifest_binds_all_current_crate_sources() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("valid-manifest");
    let fixture = ArtifactFixture::new(tmp.path(), &crate_dir);
    let manifest = fixture.verify().expect("valid manifest must verify");
    let expected_sources =
        doc::source_records_to_value(&doc::source_inventory(&crate_dir).expect("inventory"));
    assert_eq!(manifest["source_files"], expected_sources);
    let paths: BTreeSet<&str> = fixture.sources.iter().map(|r| r.path.as_str()).collect();
    for required in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        "README.md",
        "src/lib.rs",
        "src/main.rs",
        "tests/document_core.rs",
    ] {
        assert!(paths.contains(required), "missing crate source {required}");
    }
}

#[test]
fn manifest_identity_and_hash_mutations_are_rejected() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("identity-mutations");

    for (field, value, message) in [
        ("component", "different-component", "manifest component"),
        ("protocol", "narwhal-document-core 2", "manifest protocol"),
        ("rust_toolchain", "stable", "manifest rust_toolchain"),
        (
            "linux_build_image",
            "mutable:latest",
            "manifest linux_build_image",
        ),
    ] {
        let child = tmp.path().join(field);
        fs::create_dir_all(&child).expect("mkdir");
        let mut fixture = ArtifactFixture::new(&child, &crate_dir);
        fixture.manifest[field] = json!(value);
        fixture.write_manifest();
        let err = fixture.verify().expect_err("must reject mutated identity");
        assert!(
            err.contains(message),
            "field {field}: expected {message:?} in {err:?}"
        );
    }

    let child = tmp.path().join("artifact-hash");
    fs::create_dir_all(&child).expect("mkdir");
    let mut fixture = ArtifactFixture::new(&child, &crate_dir);
    fixture.manifest["artifacts"][0]["sha256"] = json!("0".repeat(64));
    fixture.write_manifest();
    let err = fixture.verify().expect_err("must reject artifact hash");
    assert!(err.contains("manifest hash differs"), "got: {err}");

    let child = tmp.path().join("source-hash");
    fs::create_dir_all(&child).expect("mkdir");
    let mut fixture = ArtifactFixture::new(&child, &crate_dir);
    fixture.manifest["source_files"][0]["sha256"] = json!("0".repeat(64));
    fixture.write_manifest();
    let err = fixture.verify().expect_err("must reject source hash");
    assert!(err.contains("source inventory differs"), "got: {err}");
}

#[test]
fn source_addition_and_source_content_drift_are_rejected() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("source-drift");

    for mutation in ["addition", "content"] {
        let child = tmp.path().join(mutation);
        fs::create_dir_all(&child).expect("mkdir");
        let fixture = ArtifactFixture::new(&child, &crate_dir);
        let copied_crate = child.join("crate");
        copy_crate_without_target(&crate_dir, &copied_crate);
        if mutation == "addition" {
            fs::write(
                copied_crate.join("src").join("unexpected.rs"),
                "pub const DRIFT: bool = true;\n",
            )
            .expect("write unexpected.rs");
        } else {
            let main_rs = copied_crate.join("src").join("main.rs");
            let mut text = fs::read_to_string(&main_rs).expect("read main.rs");
            text.push('\n');
            fs::write(&main_rs, text).expect("write main.rs");
        }
        let mut inspector = |p: &Path, name: &str| Ok(ArtifactFixture::record(p, name));
        let err =
            doc::verify_directory_with_inspector(&fixture.root, &copied_crate, &mut inspector)
                .expect_err("must reject crate source drift");
        assert!(
            err.contains("source inventory differs"),
            "mutation {mutation}: got {err:?}"
        );
    }
}

#[test]
fn artifact_corruption_is_rejected_before_binary_inspection() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("corruption");
    let fixture = ArtifactFixture::new(tmp.path(), &crate_dir);
    let linux = &fixture.paths["linux-x86_64"];
    let mut content = fs::read(linux).expect("read linux artifact");
    content[0] ^= 0x01;
    fs::write(linux, &content).expect("write corrupted artifact");

    let mut inspected = false;
    let mut inspector = |_p: &Path, _name: &str| -> Result<Value, String> {
        inspected = true;
        Ok(json!({}))
    };
    let err = doc::verify_directory_with_inspector(&fixture.root, &crate_dir, &mut inspector)
        .expect_err("must reject corrupted artifact");
    assert!(err.contains("manifest hash differs"), "got: {err}");
    assert!(
        !inspected,
        "binary inspector must not be invoked after hash mismatch"
    );
}

#[test]
fn missing_and_extra_artifacts_are_rejected() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("missing-extra");

    let missing_parent = tmp.path().join("missing");
    fs::create_dir_all(&missing_parent).expect("mkdir");
    let missing = ArtifactFixture::new(&missing_parent, &crate_dir);
    fs::remove_file(&missing.paths["windows-x86_64"]).expect("unlink windows artifact");
    let err = missing.verify().expect_err("must reject missing artifact");
    assert!(err.contains("artifact set differs"), "got: {err}");

    let extra_parent = tmp.path().join("extra");
    fs::create_dir_all(&extra_parent).expect("mkdir");
    let extra = ArtifactFixture::new(&extra_parent, &crate_dir);
    fs::write(extra.root.join("untracked.txt"), "not allowed\n").expect("write extra file");
    let err = extra.verify().expect_err("must reject extra file");
    assert!(err.contains("artifact set differs"), "got: {err}");

    let dir_parent = tmp.path().join("extra-directory");
    fs::create_dir_all(&dir_parent).expect("mkdir");
    let extra_dir = ArtifactFixture::new(&dir_parent, &crate_dir);
    fs::create_dir(extra_dir.root.join("empty")).expect("mkdir extra dir");
    let err = extra_dir.verify().expect_err("must reject extra directory");
    assert!(err.contains("artifact set differs"), "got: {err}");
}

#[test]
fn windows_protocol_bytes_must_be_exact_and_unique() {
    let tmp = TestTempDir::new("win-protocol");
    let binary = tmp.path().join("protocol.exe");
    let mut valid = Vec::new();
    valid.extend_from_slice(b"prefix\0");
    valid.extend_from_slice(doc::PROTOCOL.as_bytes());
    valid.extend_from_slice(b"\0suffix");
    fs::write(&binary, &valid).expect("write valid");
    doc::inspect_windows_protocol_bytes(&binary).expect("valid protocol bytes must pass");

    for payload in [
        &b"narwhal-document-core 2"[..],
        &b"narwhal-document-core 1\0narwhal-document-core 1"[..],
        &b"no protocol"[..],
    ] {
        fs::write(&binary, payload).expect("write invalid");
        let err = doc::inspect_windows_protocol_bytes(&binary)
            .expect_err("must reject invalid protocol bytes");
        assert!(err.contains("protocol bytes differ"), "got: {err}");
    }
}

#[cfg(unix)]
#[test]
fn linux_version_protocol_must_be_exact() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TestTempDir::new("linux-protocol");
    let executable = tmp.path().join("version-probe");
    fs::write(
        &executable,
        "#!/bin/sh\nprintf 'narwhal-document-core 1\\n'\n",
    )
    .expect("write probe");
    let mut perms = fs::metadata(&executable).expect("meta").permissions();
    perms.set_mode(perms.mode() | 0o100);
    fs::set_permissions(&executable, perms).expect("chmod");
    doc::execute_protocol(&executable).expect("exact protocol must pass");

    fs::write(
        &executable,
        "#!/bin/sh\nprintf 'narwhal-document-core 2\\n'\n",
    )
    .expect("write wrong probe");
    let err = doc::execute_protocol(&executable).expect_err("must reject wrong protocol");
    assert!(err.contains("--version output differs"), "got: {err}");
}

#[test]
fn reproducible_mode_runs_two_isolated_builds_per_platform() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("repro-mode");

    let run_case = |reproducible: bool| -> (BTreeMap<String, usize>, Value) {
        let mut calls: BTreeMap<String, usize> = doc::PLATFORMS
            .iter()
            .map(|s| (s.name.to_owned(), 0usize))
            .collect();
        let mut linux_count = 0usize;
        let mut windows_count = 0usize;

        let mut linux_fn = |workspace: &Path, _epoch: u64| -> Result<PathBuf, String> {
            linux_count += 1;
            fs::create_dir_all(workspace).map_err(|e| e.to_string())?;
            let artifact = workspace.join(
                doc::platform_spec("linux-x86_64")
                    .expect("linux spec")
                    .filename,
            );
            fs::write(&artifact, b"linux-x86_64").map_err(|e| e.to_string())?;
            Ok(artifact)
        };
        let mut windows_fn = |workspace: &Path, _epoch: u64| -> Result<PathBuf, String> {
            windows_count += 1;
            fs::create_dir_all(workspace).map_err(|e| e.to_string())?;
            let artifact = workspace.join(
                doc::platform_spec("windows-x86_64")
                    .expect("win spec")
                    .filename,
            );
            fs::write(&artifact, b"windows-x86_64").map_err(|e| e.to_string())?;
            Ok(artifact)
        };
        let mut staging_fn = |_staging: &Path,
                              _binaries: &BTreeMap<String, PathBuf>,
                              _epoch: u64,
                              _sources: &[doc::SourceFileRecord],
                              bpp: u64|
         -> Result<Value, String> {
            Ok(json!({"artifacts": [], "builds_per_platform": bpp}))
        };
        let mut publish_fn = |_staging: &Path, _output: &Path| -> Result<(), String> { Ok(()) };
        let mut verify_fn =
            |_output: &Path| -> Result<Value, String> { Ok(json!({"artifacts": []})) };
        let mut current_sources = || -> Result<Vec<doc::SourceFileRecord>, String> { Ok(vec![]) };

        let mut hooks = doc::BuildHooks {
            build_linux: &mut linux_fn,
            build_windows: &mut windows_fn,
            write_staging: &mut staging_fn,
            publish_atomically: &mut publish_fn,
            verify_directory: &mut verify_fn,
        };
        let out = tmp.path().join(if reproducible {
            "reproducible"
        } else {
            "single"
        });
        let manifest = doc::build_with_hooks(
            &crate_dir,
            &out,
            0,
            reproducible,
            vec![],
            &mut current_sources,
            &mut hooks,
        )
        .expect("build_with_hooks");
        calls.insert("linux-x86_64".into(), linux_count);
        calls.insert("windows-x86_64".into(), windows_count);
        (calls, manifest)
    };

    let (single_calls, single_manifest) = run_case(false);
    assert_eq!(single_calls["linux-x86_64"], 1);
    assert_eq!(single_calls["windows-x86_64"], 1);
    assert_eq!(single_manifest["builds_per_platform"], json!(1));

    let (repro_calls, repro_manifest) = run_case(true);
    assert_eq!(repro_calls["linux-x86_64"], 2);
    assert_eq!(repro_calls["windows-x86_64"], 2);
    assert_eq!(repro_manifest["builds_per_platform"], json!(2));
}

#[test]
fn two_clean_build_hash_comparison_covers_both_platforms() {
    let tmp = TestTempDir::new("clean-hashes");
    let mut builds: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for spec in doc::PLATFORMS {
        let first = tmp.path().join(format!("{}-first", spec.name));
        let second = tmp.path().join(format!("{}-second", spec.name));
        fs::write(&first, spec.name.as_bytes()).expect("write first");
        fs::copy(&first, &second).expect("copy second");
        builds.insert(spec.name.to_owned(), vec![first, second]);
    }
    let hashes = doc::reproducible_hashes(&builds).expect("matching hashes must pass");
    assert_eq!(hashes.len(), doc::PLATFORMS.len());

    fs::write(&builds["windows-x86_64"][1], b"mutated").expect("mutate windows build");
    let err = doc::reproducible_hashes(&builds).expect_err("must reject differing builds");
    assert!(
        err.contains("two clean windows-x86_64 builds differ"),
        "got: {err}"
    );
}

#[test]
fn glibc_ceiling_build_id_and_nonzero_pe_timestamp_are_rejected() {
    let tmp = TestTempDir::new("glibc-buildid-pe");

    assert_eq!(
        doc::parse_elf_max_glibc("Name: GLIBC_2.28\nName: GLIBC_2.17\n").expect("2.28 ok"),
        (2, 28)
    );
    let err = doc::parse_elf_max_glibc("Name: GLIBC_2.29\n").expect_err("2.29 must fail");
    assert!(err.contains("above GLIBC_2.28"), "got: {err}");

    doc::check_no_elf_build_id("NT_GNU_ABI_TAG\n").expect("no build id ok");
    let err = doc::check_no_elf_build_id("GNU_BUILD_ID\nBuild ID: 1234\n")
        .expect_err("build id must fail");
    assert!(err.contains("forbidden linker build ID"), "got: {err}");

    let pe = tmp.path().join("timestamp.exe");
    doc::write_synthetic_pe(&pe, 1).expect("write synthetic pe");
    assert_eq!(doc::pe_timestamp(&pe).expect("read timestamp"), 1);

    let mut objdump =
        String::from("file format pei-x86-64\nPE32+\nCharacteristics 0x22e\n executable\n");
    for dll in doc::WINDOWS_IMPORTS {
        objdump.push_str(&format!("DLL Name: {dll}\n"));
    }
    let err = doc::inspect_windows_with_objdump(&pe, &objdump)
        .expect_err("nonzero PE timestamp must be rejected");
    assert!(err.contains("nonzero PE timestamp"), "got: {err}");
}

#[test]
fn real_rust_binary_protocol_and_pack_inspect_unpack_round_trip() {
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let tmp = TestTempDir::new("real-binary");
    let target = tmp.path().join("native-target");

    let output = Command::new("cargo")
        .arg(format!("+{}", doc::RUST_TOOLCHAIN))
        .args([
            "build",
            "--release",
            "--locked",
            "--offline",
            "--manifest-path",
        ])
        .arg(crate_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .current_dir(&root)
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_NET_OFFLINE", "true")
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .expect("build native/document_core");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "cargo build document_core failed:\n{combined}"
    );

    let exe_name = if cfg!(windows) {
        "narwhal-document-core.exe"
    } else {
        "narwhal-document-core"
    };
    let executable = target.join("release").join(exe_name);
    doc::execute_protocol(&executable).expect("execute_protocol on real binary");
    doc::execute_container_smoke(&executable).expect("execute_container_smoke on real binary");
}

#[test]
fn forbidden_and_unexpected_dynamic_dependencies_are_rejected() {
    let elf_header = "Class: ELF64\nType: DYN (Position-Independent Executable file)\nMachine: Advanced Micro Devices X86-64\n";
    doc::parse_elf_header(elf_header).expect("valid ELF header");
    let forbidden = vec![
        "libc.so.6".to_owned(),
        "libgcc_s.so.1".to_owned(),
        "libpthread.so.0".to_owned(),
    ];
    let err = doc::check_elf_dependencies(&forbidden).expect_err("forbidden runtime must fail");
    assert!(err.contains("forbidden runtime"), "got: {err}");

    let mut objdump =
        String::from("file format pei-x86-64\nPE32+\nCharacteristics 0x22e\n executable\n");
    for dll in doc::WINDOWS_IMPORTS {
        objdump.push_str(&format!("DLL Name: {dll}\n"));
    }
    objdump.push_str("DLL Name: unexpected.dll\n");
    let err = doc::parse_windows_objdump(&objdump).expect_err("unexpected DLL must fail");
    assert!(err.contains("unexpected Windows"), "got: {err}");
}

#[test]
fn rpc_source_aggregate_and_self_check_work() {
    let root = repo_root();
    let agg_reply =
        doc::dispatch(&root, &json!({"action": "source_aggregate"})).expect("rpc source_aggregate");
    let agg = agg_reply.as_str().expect("string sha256");
    assert_eq!(agg.len(), 64);
    assert!(agg.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

    let check_reply =
        doc::dispatch(&root, &json!({"action": "self_check"})).expect("rpc self_check");
    assert_eq!(check_reply["ok"], json!(true));
    assert_eq!(check_reply["source_aggregate_sha256"], json!(agg));
}

#[test]
fn document_core_sources_avoid_randomly_seeded_std_collections() {
    // std's HashMap/HashSet seed RandomState through ProcessPrng, which makes the
    // x86_64-pc-windows-gnu build import bcryptprimitives.dll; WINDOWS_IMPORTS does not
    // admit it, so the real Windows build would be refused. Use BTreeMap/BTreeSet.
    let root = repo_root();
    let crate_dir = doc::crate_dir(&root);
    let mut offenders = Vec::new();
    let mut stack = vec![crate_dir.join("src")];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = fs::read_to_string(&path).expect("read source");
                for word in ["HashMap", "HashSet", "RandomState"] {
                    if text.contains(word) {
                        offenders.push(format!("{}: {word}", path.display()));
                    }
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:?}");
    assert!(!doc::WINDOWS_IMPORTS.contains(&"bcryptprimitives.dll"));
}

/// Explicit qualification only: unlike the availability check above, missing
/// staging is a failure. This uses real inspectors, not ArtifactFixture's hook.
#[test]
#[ignore = "requires a freshly built two-platform reproducible artifact directory"]
fn required_staged_artifacts_fail_closed_on_missing_or_corrupt_binary() {
    let staged = PathBuf::from(
        std::env::var_os("NARWHAL_DOCUMENT_CORE_STAGED_ARTIFACTS")
            .expect("set NARWHAL_DOCUMENT_CORE_STAGED_ARTIFACTS to fresh reproducible output"),
    );
    let crate_dir = doc::crate_dir(&repo_root());
    let manifest = doc::verify_directory(&staged, &crate_dir)
        .expect("both real staged binaries and their current-source manifest must verify");
    assert_eq!(manifest["builds_per_platform"], 2);
    for spec in doc::PLATFORMS {
        let tmp = TestTempDir::new("required-staging");
        let copy = tmp.path().join("document-core");
        copy_crate_without_target(&staged, &copy);
        let binary = copy.join(spec.name).join(spec.filename);
        let original = fs::read(&binary).expect("staged binary exists");
        let mut corrupt = original.clone();
        assert!(!corrupt.is_empty());
        corrupt[0] ^= 1;
        fs::write(&binary, corrupt).expect("corrupt disposable binary");
        let err = doc::verify_directory(&copy, &crate_dir)
            .expect_err("corrupt staged binary must be rejected");
        assert!(err.contains("manifest hash differs"), "{err}");
        fs::write(&binary, original).expect("restore disposable binary");
        doc::verify_directory(&copy, &crate_dir).expect("restored staged binaries must verify");
        fs::remove_file(&binary).expect("remove disposable binary");
        assert!(
            doc::verify_directory(&copy, &crate_dir).is_err(),
            "missing {} binary must be rejected",
            spec.name
        );
    }
}

/// Honest hashes must not turn malformed binaries or a wrong CLI ABI into an
/// admitted release. Both platforms are inspected by the production verifier.
#[test]
#[ignore = "requires a freshly built two-platform reproducible artifact directory"]
fn required_staged_artifacts_reject_format_and_protocol_with_updated_hashes() {
    let staged = PathBuf::from(
        std::env::var_os("NARWHAL_DOCUMENT_CORE_STAGED_ARTIFACTS")
            .expect("set NARWHAL_DOCUMENT_CORE_STAGED_ARTIFACTS to fresh reproducible output"),
    );
    let crate_dir = doc::crate_dir(&repo_root());
    let manifest = doc::verify_directory(&staged, &crate_dir).expect("real staged admission");
    assert_eq!(manifest["builds_per_platform"], 2);
    for spec in doc::PLATFORMS {
        for wrong_protocol in [false, true] {
            let tmp = TestTempDir::new("required-format-protocol");
            let copy = tmp.path().join("document-core");
            copy_crate_without_target(&staged, &copy);
            let binary = copy.join(spec.name).join(spec.filename);
            let original = fs::read(&binary).unwrap();
            let mut corrupt = original.clone();
            if wrong_protocol {
                let protocol = doc::PROTOCOL.as_bytes();
                let positions: Vec<_> = corrupt
                    .windows(protocol.len())
                    .enumerate()
                    .filter_map(|(i, bytes)| (bytes == protocol).then_some(i))
                    .collect();
                assert!(!positions.is_empty(), "real protocol bytes must exist");
                for pos in positions {
                    corrupt[pos + protocol.len() - 1] = b'9';
                }
            } else {
                corrupt[0] ^= 1;
            }
            fs::write(&binary, corrupt).unwrap();
            let mut updated = manifest.clone();
            let record = updated["artifacts"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|r| r["platform"] == spec.name)
                .unwrap();
            record["sha256"] = json!(doc::sha256_file(&binary).unwrap());
            record["size"] = json!(fs::metadata(&binary).unwrap().len());
            fs::write(
                copy.join(doc::MANIFEST_NAME),
                serde_json::to_vec_pretty(&updated).unwrap(),
            )
            .unwrap();
            let err = doc::verify_directory(&copy, &crate_dir)
                .expect_err("honestly hashed wrong format/protocol must be refused");
            assert!(
                !err.contains("manifest hash differs"),
                "must reach actual inspector: {err}"
            );
            if wrong_protocol {
                assert!(err.contains("protocol"), "{err}");
            }
            eprintln!(
                "{} {} refused: {err}",
                spec.name,
                if wrong_protocol { "protocol" } else { "format" }
            );
            fs::write(&binary, original).unwrap();
            fs::write(
                copy.join(doc::MANIFEST_NAME),
                serde_json::to_vec_pretty(&manifest).unwrap(),
            )
            .unwrap();
            doc::verify_directory(&copy, &crate_dir).expect("restored actual artifacts admit");
        }
    }
}
