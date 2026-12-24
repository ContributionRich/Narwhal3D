//! Contract tests for Rust selection-core artifact build, verification, and source binding.
//!
//! Replaces `spike/test_selection_core_packaging.py` and covers the portable verification/build
//! invariants previously in `scripts/build_selection_core.py` and
//! `scripts/verify_selection_core.py`, plus the RPC that the retained
//! `native/selection_core/qualify_snap_activation.py` uses.

use narwhal_source_tools::selection_core::{
    build_self_check, cargo_command, cargo_environment, dispatch, is_valid_sha256,
    parse_elf_exports, parse_elf_header, parse_elf_max_glibc, parse_elf_needed, parse_pe_objdump,
    pe_timestamp, replace_output, resolve_cargo_target_dir, resolve_output_dir, sha256_file,
    source_aggregate, source_inventory, verify_directory_with_inspector, verify_self_check,
    write_staging_with_inspector, ABI_VERSION, COMPONENT, EXPECTED_EXPORTS, LINUX_NEEDED,
    MANIFEST_NAME, PLATFORMS, RUST_TOOLCHAIN, WINDOWS_IMPORTS,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-selcore-test-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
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

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn crate_dir() -> PathBuf {
    repo_root().join("native").join("selection_core")
}

fn copy_crate_inputs(src: &Path, dst: &Path) {
    for rel in [
        ".cargo/config.toml",
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain.toml",
    ] {
        let from = src.join(rel);
        let to = dst.join(rel);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from, to).unwrap();
    }
    copy_rs_tree(&src.join("src"), &dst.join("src"));
}

fn copy_rs_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_rs_tree(&path, &target);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            fs::copy(&path, &target).unwrap();
        }
    }
}

fn synthetic_pe(machine: u16, timestamp: u32) -> Vec<u8> {
    let pe_offset: u32 = 0x80;
    let mut buf = vec![0u8; 0x80 + 4 + 20];
    buf[0] = b'M';
    buf[1] = b'Z';
    buf[0x3C..0x40].copy_from_slice(&pe_offset.to_le_bytes());
    buf[0x80..0x84].copy_from_slice(b"PE\0\0");
    buf[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
    buf[0x88..0x8C].copy_from_slice(&timestamp.to_le_bytes());
    buf
}

fn mock_inspect(path: &Path, platform_name: &str) -> Result<Value, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    let digest = sha256_file(path)?;
    match platform_name {
        "linux-x86_64" => Ok(json!({
            "platform": "linux-x86_64",
            "target": "x86_64-unknown-linux-gnu",
            "path": "linux-x86_64/libnarwhal_selection_core.so",
            "size": size,
            "sha256": digest,
            "abi": ABI_VERSION,
            "machine": "elf64-x86-64",
            "exports": EXPECTED_EXPORTS.as_slice(),
            "dependencies": LINUX_NEEDED,
            "max_glibc": "2.35",
            "abi_executed": true,
        })),
        "windows-x86_64" => Ok(json!({
            "platform": "windows-x86_64",
            "target": "x86_64-pc-windows-gnu",
            "path": "windows-x86_64/narwhal_selection_core.dll",
            "size": size,
            "sha256": digest,
            "abi": ABI_VERSION,
            "machine": "pe32plus-x86-64",
            "exports": EXPECTED_EXPORTS.as_slice(),
            "dependencies": WINDOWS_IMPORTS,
            "coff_timestamp": 0,
            "abi_executed": false,
        })),
        other => Err(format!("unknown platform {other}")),
    }
}

#[test]
fn builder_and_verifier_self_checks_pass_and_match_crate_exports() {
    build_self_check().expect("builder self-check should pass");
    let aggregate = verify_self_check(&crate_dir()).expect("verifier self-check should pass");
    assert!(is_valid_sha256(&aggregate));
    assert!(EXPECTED_EXPORTS.contains(&"narwhal_nearest_projected_polylines_clipped_f64"));
    assert!(EXPECTED_EXPORTS.contains(&"narwhal_selection_core_abi_version"));

    // Verify EXPECTED_EXPORTS matches every `#[no_mangle] pub ... extern "C" fn` in native/selection_core/src.
    let mut found = Vec::new();
    let fn_re = regex::Regex::new(r#"extern\s+"C"\s+fn\s+(narwhal_[A-Za-z0-9_]+)\b"#).unwrap();
    for entry in source_inventory(&crate_dir()).unwrap() {
        if entry.path.ends_with(".rs") {
            let text = fs::read_to_string(crate_dir().join(&entry.path)).unwrap();
            for cap in fn_re.captures_iter(&text) {
                found.push(cap[1].to_string());
            }
        }
    }
    found.sort();
    let expected: Vec<String> = EXPECTED_EXPORTS.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(
        found, expected,
        "EXPECTED_EXPORTS must match exact C ABI exports in native/selection_core/src"
    );
}

#[test]
fn cargo_commands_and_environment_are_deterministic() {
    for spec in PLATFORMS {
        let clean = cargo_command("clean", spec.target).unwrap();
        assert_eq!(clean, vec!["cargo", "+1.95.0", "clean"]);
        let build = cargo_command("build", spec.target).unwrap();
        assert_eq!(
            build,
            vec![
                "cargo",
                "+1.95.0",
                "build",
                "--release",
                "--locked",
                "--offline",
                "--target",
                spec.target
            ]
        );
    }
    assert!(cargo_command("test", "x86_64-unknown-linux-gnu").is_err());

    let env = cargo_environment(0);
    assert_eq!(
        env,
        [
            ("CARGO_INCREMENTAL", "0".to_string()),
            ("LC_ALL", "C".to_string()),
            ("SOURCE_DATE_EPOCH", "0".to_string()),
            ("TZ", "UTC".to_string()),
        ]
    );
}

#[test]
fn source_inventory_and_aggregate_detect_changes_and_missing_inputs() {
    let scratch = Scratch::new("src-inv");
    let copied = scratch.path().join("selection_core");
    copy_crate_inputs(&crate_dir(), &copied);

    let first = source_inventory(&copied).unwrap();
    let second = source_inventory(&copied).unwrap();
    assert_eq!(first, second);
    let agg1 = source_aggregate(&first);
    assert_eq!(agg1, source_aggregate(&second));

    let paths: Vec<&str> = first.iter().map(|r| r.path.as_str()).collect();
    for required in [
        ".cargo/config.toml",
        "Cargo.lock",
        "Cargo.toml",
        "rust-toolchain.toml",
        "src/lib.rs",
        "src/occlusion.rs",
        "src/snap_clip.rs",
        "src/subobject.rs",
    ] {
        assert!(paths.contains(&required), "missing {required} in inventory");
    }

    // Editing a Rust source changes the aggregate hash.
    let snap_clip = copied.join("src/snap_clip.rs");
    let mut text = fs::read_to_string(&snap_clip).unwrap();
    text.push_str("\n// mutation probe\n");
    fs::write(&snap_clip, text).unwrap();
    let changed = source_inventory(&copied).unwrap();
    assert_ne!(source_aggregate(&changed), agg1);

    // Removing a required input fails closed.
    fs::remove_file(copied.join("rust-toolchain.toml")).unwrap();
    assert!(source_inventory(&copied).is_err());
}

#[test]
fn elf_metadata_parsers_accept_valid_and_refuse_drift() {
    let good_header = "\
ELF Header:
  Class:                             ELF64
  Type:                              DYN (Shared object file)
  Machine:                           Advanced Micro Devices X86-64
";
    assert!(parse_elf_header(good_header).is_ok());
    assert!(parse_elf_header(&good_header.replace("ELF64", "ELF32")).is_err());
    assert!(parse_elf_header(&good_header.replace("DYN", "EXEC")).is_err());
    assert!(
        parse_elf_header(&good_header.replace("Advanced Micro Devices X86-64", "AArch64")).is_err()
    );

    let nm = "0000000000001000 T narwhal_b\n0000000000002000 T narwhal_a\n\n";
    assert_eq!(parse_elf_exports(nm), vec!["narwhal_a", "narwhal_b"]);

    let dynamic = "\
 0x0000000000000001 (NEEDED)             Shared library: [libgcc_s.so.1]
 0x0000000000000001 (NEEDED)             Shared library: [libc.so.6]
 0x0000000000000001 (NEEDED)             Shared library: [ld-linux-x86-64.so.2]
";
    assert_eq!(
        parse_elf_needed(dynamic).unwrap(),
        LINUX_NEEDED
            .iter()
            .map(|s| (*s).to_string())
            .collect::<Vec<_>>()
    );

    assert_eq!(
        parse_elf_max_glibc("0x0010: Name: GLIBC_2.17\n0x0020: Name: GLIBC_2.35\n").unwrap(),
        (2, 35)
    );
    assert!(parse_elf_max_glibc("0x0010: Name: GLIBC_2.36\n").is_err());
    assert!(parse_elf_max_glibc("no symbol versions here").is_err());
}

#[test]
fn pe_timestamp_and_objdump_parsers_accept_valid_and_refuse_drift() {
    let scratch = Scratch::new("pe");
    let good_dll = scratch.path().join("good.dll");
    fs::write(&good_dll, synthetic_pe(0x8664, 0)).unwrap();
    assert_eq!(pe_timestamp(&good_dll).unwrap(), 0);

    let nonzero_ts = scratch.path().join("ts.dll");
    fs::write(&nonzero_ts, synthetic_pe(0x8664, 1_700_000_000)).unwrap();
    assert_eq!(pe_timestamp(&nonzero_ts).unwrap(), 1_700_000_000);

    let wrong_machine = scratch.path().join("x86.dll");
    fs::write(&wrong_machine, synthetic_pe(0x014c, 0)).unwrap();
    assert!(pe_timestamp(&wrong_machine).is_err());

    let bad_mz = scratch.path().join("bad_mz.dll");
    fs::write(&bad_mz, b"NOPE").unwrap();
    assert!(pe_timestamp(&bad_mz).is_err());

    let truncated_dos = scratch.path().join("trunc_dos.dll");
    fs::write(&truncated_dos, b"MZ\0\0").unwrap();
    assert!(pe_timestamp(&truncated_dos).is_err());

    let mut bad_pe = synthetic_pe(0x8664, 0);
    bad_pe[0x80..0x84].copy_from_slice(b"NE\0\0");
    let bad_pe_path = scratch.path().join("bad_pe.dll");
    fs::write(&bad_pe_path, bad_pe).unwrap();
    assert!(pe_timestamp(&bad_pe_path).is_err());

    let mut objdump = String::from(
        "narwhal_selection_core.dll:     file format pei-x86-64\nCharacteristics 0x2022 DLL\n",
    );
    for dll in WINDOWS_IMPORTS {
        objdump.push_str(&format!("\tDLL Name: {}\n", dll.to_ascii_uppercase()));
    }
    for (idx, sym) in EXPECTED_EXPORTS.iter().enumerate() {
        objdump.push_str(&format!("\t[{idx:4}] +base[  1] 00001000 {sym}\n"));
    }
    let (exports, imports) = parse_pe_objdump(&objdump).unwrap();
    assert_eq!(
        exports,
        EXPECTED_EXPORTS
            .iter()
            .map(|s| (*s).to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        imports,
        WINDOWS_IMPORTS
            .iter()
            .map(|s| (*s).to_string())
            .collect::<Vec<_>>()
    );
    assert!(parse_pe_objdump("file format elf64-x86-64").is_err());
}

#[test]
fn replace_output_refuses_unowned_directory_and_preserves_contents() {
    let scratch = Scratch::new("replace");
    let foreign = scratch.path().join("foreign-output");
    fs::create_dir(&foreign).unwrap();
    let sentinel = foreign.join("keep.txt");
    fs::write(&sentinel, "not builder-owned\n").unwrap();

    let staging = scratch.path().join("staging");
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("marker.txt"), "new").unwrap();

    let err = replace_output(&staging, &foreign).unwrap_err();
    assert!(err.contains("unowned"), "unexpected error: {err}");
    assert_eq!(
        fs::read_to_string(&sentinel).unwrap(),
        "not builder-owned\n"
    );
    assert!(
        staging.is_dir(),
        "staging should remain untouched on refusal"
    );

    // Replacing a regular file is also refused.
    let regular_file = scratch.path().join("not-a-dir");
    fs::write(&regular_file, "file").unwrap();
    assert!(replace_output(&staging, &regular_file).is_err());

    // Replacing a builder-owned output directory succeeds.
    let owned = scratch.path().join("owned-output");
    fs::create_dir(&owned).unwrap();
    fs::write(
        owned.join(MANIFEST_NAME),
        serde_json::to_string(&json!({"schema": 1, "component": COMPONENT})).unwrap(),
    )
    .unwrap();
    replace_output(&staging, &owned).unwrap();
    assert_eq!(fs::read_to_string(owned.join("marker.txt")).unwrap(), "new");
}

#[test]
fn verifier_accepts_staged_artifacts_and_refuses_byte_flip_and_source_drift() {
    let scratch = Scratch::new("verify");
    let copied_crate = scratch.path().join("selection_core");
    copy_crate_inputs(&crate_dir(), &copied_crate);

    let bin_dir = scratch.path().join("bins");
    fs::create_dir(&bin_dir).unwrap();
    let linux_bin = bin_dir.join("libnarwhal_selection_core.so");
    let windows_bin = bin_dir.join("narwhal_selection_core.dll");
    fs::write(&linux_bin, b"\x7fELF-mock-linux-selection-core-binary").unwrap();
    fs::write(&windows_bin, synthetic_pe(0x8664, 0)).unwrap();

    let mut binaries = BTreeMap::new();
    binaries.insert("linux-x86_64".to_string(), linux_bin);
    binaries.insert("windows-x86_64".to_string(), windows_bin);

    let staged = scratch.path().join("staged");
    fs::create_dir(&staged).unwrap();
    let manifest =
        write_staging_with_inspector(&copied_crate, &staged, &binaries, 0, mock_inspect).unwrap();
    assert_eq!(manifest["rust_toolchain"], RUST_TOOLCHAIN);
    assert_eq!(manifest["abi"], ABI_VERSION);

    // Independent verification passes.
    let verified = verify_directory_with_inspector(&staged, &copied_crate, mock_inspect).unwrap();
    assert_eq!(verified["abi"], ABI_VERSION);

    // Byte-flip mutation: corrupting a single byte in the Linux binary must fail
    // BEFORE the inspector is ever invoked (keeping mutated ELFs out of dlopen).
    let linux_staged = staged.join("linux-x86_64/libnarwhal_selection_core.so");
    let original = fs::read(&linux_staged).unwrap();
    let mut mutated = original.clone();
    let last = mutated.last_mut().unwrap();
    *last ^= 0x01;
    fs::write(&linux_staged, &mutated).unwrap();

    let inspector_called = AtomicBool::new(false);
    let err = verify_directory_with_inspector(&staged, &copied_crate, |p, plat| {
        inspector_called.store(true, Ordering::SeqCst);
        mock_inspect(p, plat)
    })
    .unwrap_err();
    assert!(err.contains("hash differs"), "unexpected error: {err}");
    assert!(
        !inspector_called.load(Ordering::SeqCst),
        "inspector must not be called on a hash-mismatched artifact"
    );

    // Restoring original bytes makes verification pass again.
    fs::write(&linux_staged, &original).unwrap();
    assert_eq!(
        verify_directory_with_inspector(&staged, &copied_crate, mock_inspect).unwrap()["abi"],
        ABI_VERSION
    );

    // Source-set mutation: changing a crate source file must make verification fail.
    let lib_rs = copied_crate.join("src/lib.rs");
    let original_rs = fs::read_to_string(&lib_rs).unwrap();
    fs::write(&lib_rs, format!("{original_rs}\n// source drift\n")).unwrap();
    let src_err =
        verify_directory_with_inspector(&staged, &copied_crate, mock_inspect).unwrap_err();
    assert!(
        src_err.contains("source inventory differs"),
        "unexpected error: {src_err}"
    );
    fs::write(&lib_rs, original_rs).unwrap();
    assert!(verify_directory_with_inspector(&staged, &copied_crate, mock_inspect).is_ok());

    // Extra unexpected file in artifact directory is refused.
    let stray = staged.join("stray.txt");
    fs::write(&stray, "unexpected").unwrap();
    assert!(verify_directory_with_inspector(&staged, &copied_crate, mock_inspect).is_err());
    fs::remove_file(&stray).unwrap();
    assert!(verify_directory_with_inspector(&staged, &copied_crate, mock_inspect).is_ok());
}

#[test]
fn cli_self_checks_and_argument_validation() {
    let exe = env!("CARGO_BIN_EXE_narwhal-source-tools");

    let build_ok = Command::new(exe)
        .args(["selection-core", "build", "--self-check"])
        .output()
        .unwrap();
    assert!(
        build_ok.status.success(),
        "build --self-check failed: {}",
        String::from_utf8_lossy(&build_ok.stderr)
    );
    assert!(
        String::from_utf8_lossy(&build_ok.stdout).contains("selection-core build self-check: OK")
    );

    let verify_ok = Command::new(exe)
        .args(["selection-core", "verify", "--self-check"])
        .output()
        .unwrap();
    assert!(
        verify_ok.status.success(),
        "verify --self-check failed: {}",
        String::from_utf8_lossy(&verify_ok.stderr)
    );
    assert!(
        String::from_utf8_lossy(&verify_ok.stdout).contains("selection-core verify self-check: OK")
    );

    let bad_epoch = Command::new(exe)
        .args(["selection-core", "build", "--source-date-epoch", "-1"])
        .output()
        .unwrap();
    assert!(!bad_epoch.status.success());

    let missing_arg = Command::new(exe)
        .args(["selection-core", "verify"])
        .output()
        .unwrap();
    assert!(!missing_arg.status.success());
}

#[test]
fn relative_output_dir_and_cargo_target_dir_resolve_cleanly() {
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();

    // Single-segment relative path, "./" prefix, trailing separator, and "." all resolve cleanly.
    let (parent, resolved) = resolve_output_dir(Path::new("rel-selcore-out")).unwrap();
    assert_eq!(parent, cwd);
    assert_eq!(resolved, cwd.join("rel-selcore-out"));

    let (parent_dot, resolved_dot) = resolve_output_dir(Path::new("./rel-selcore-out/")).unwrap();
    assert_eq!(parent_dot, cwd);
    assert_eq!(resolved_dot, cwd.join("rel-selcore-out"));

    let (parent_cur, resolved_cur) = resolve_output_dir(Path::new(".")).unwrap();
    assert_eq!(resolved_cur, cwd);
    assert_eq!(parent_cur, cwd.parent().unwrap());

    if let Some(cwd_parent) = cwd.parent() {
        let (parent_up_child, resolved_up_child) =
            resolve_output_dir(Path::new("../rel-selcore-out")).unwrap();
        assert_eq!(parent_up_child, cwd_parent);
        assert_eq!(resolved_up_child, cwd_parent.join("rel-selcore-out"));

        if let Some(grandparent) = cwd_parent.parent() {
            let (parent_up, resolved_up) = resolve_output_dir(Path::new("..")).unwrap();
            assert_eq!(resolved_up, cwd_parent);
            assert_eq!(parent_up, grandparent);
        }
    }

    // Relative CARGO_TARGET_DIR resolves against crate_dir (matching Cargo's current_dir),
    // while absolute CARGO_TARGET_DIR is preserved verbatim.
    let crate_path = crate_dir();
    assert_eq!(
        resolve_cargo_target_dir(&crate_path, None),
        crate_path.join("target")
    );
    assert_eq!(
        resolve_cargo_target_dir(&crate_path, Some(std::ffi::OsStr::new(""))),
        crate_path.join("target")
    );
    assert_eq!(
        resolve_cargo_target_dir(&crate_path, Some(std::ffi::OsStr::new("custom-target"))),
        crate_path.join("custom-target")
    );
    let abs_target = std::env::temp_dir().join("narwhal-abs-target");
    assert_eq!(
        resolve_cargo_target_dir(&crate_path, Some(abs_target.as_os_str())),
        abs_target
    );
}

#[test]
fn activation_rpc_matches_the_library_and_refuses_bad_requests() {
    let root = repo_root();
    let call = |extra: Value| {
        let mut request = json!({"root": root});
        for (key, value) in extra.as_object().unwrap() {
            request[key] = value.clone();
        }
        dispatch(&request)
    };
    let metadata = call(json!({"action": "metadata"})).unwrap();
    assert_eq!(metadata["manifest_name"], MANIFEST_NAME);
    assert_eq!(
        metadata["expected_exports"],
        json!(EXPECTED_EXPORTS.as_slice())
    );

    let expected = source_inventory(&crate_dir()).unwrap();
    let records = call(json!({"action": "inventory"})).unwrap();
    assert_eq!(
        records,
        Value::Array(expected.iter().map(|r| r.to_json()).collect())
    );
    assert_eq!(
        call(json!({"action": "aggregate", "records": records})).unwrap(),
        json!(source_aggregate(&expected))
    );

    // Real inspectors are used: mock binaries must never become a staged artifact.
    let scratch = Scratch::new("rpc");
    let linux = scratch.path().join("libnarwhal_selection_core.so");
    let windows = scratch.path().join("narwhal_selection_core.dll");
    fs::write(&linux, b"not an ELF file").unwrap();
    fs::write(&windows, synthetic_pe(0x8664, 0)).unwrap();
    let staging = scratch.path().join("staging");
    fs::create_dir(&staging).unwrap();
    call(json!({
        "action": "write_staging", "staging": staging, "epoch": 0,
        "binaries": {"linux-x86_64": linux, "windows-x86_64": windows},
    }))
    .unwrap_err();
    assert!(!staging.join(MANIFEST_NAME).exists());

    for (request, problem) in [
        (
            json!({"action": "aggregate", "records": []}),
            "records missing",
        ),
        (
            json!({"action": "aggregate", "records": [{"path": "a"}]}),
            "lacks sha256",
        ),
        (
            json!({"action": "verify_directory", "directory": "artifacts"}),
            "must be absolute",
        ),
        (json!({"action": "verify_directory"}), "directory missing"),
        (
            json!({"action": "write_staging", "staging": scratch.path(), "binaries": {}, "epoch": -1}),
            "non-negative",
        ),
        (
            json!({"action": "activate"}),
            "unknown selection-core action",
        ),
    ] {
        let error = call(request).unwrap_err();
        assert!(error.contains(problem), "{problem}: {error}");
    }
}

#[test]
fn activation_producer_is_published_and_owns_no_artifact_policy() {
    let path = "native/selection_core/qualify_snap_activation.py";
    let source = fs::read_to_string(repo_root().join(path)).unwrap();
    for retired in ["build_selection_core", "verify_selection_core"] {
        assert!(!source.contains(retired), "{path} still needs {retired}");
        assert!(!repo_root().join(format!("scripts/{retired}.py")).exists());
    }
    // Every activation contract named in review stays in the producer.
    for contract in [
        "def reusable_builds(",
        "def atomic_copy(",
        "os.fsync(directory)",
        "refused: destination changed externally",
        "snap_clip_abi_witness.c",
        "ordinary-windows-adapter-wine",
        "ordinary-gui-zoom-red",
        "ordinary-gui-restored-green",
    ] {
        assert!(source.contains(contract), "{path} lost {contract}");
    }
    let publication: Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("native/source_tools/src/publication.json")).unwrap(),
    )
    .unwrap();
    assert!(publication["NATIVE_FILES"]["$tuple"]
        .as_array()
        .unwrap()
        .contains(&json!(path)));
}
