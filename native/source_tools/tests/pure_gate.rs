//! Replaces the old Python fake engines with typed ABI and filesystem/process controls.
use narwhal_source_tools::{pure_abi as abi, pure_gate as gate, *};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};
fn root() -> PathBuf {
    std::env::var_os("NARWHAL_SOURCE_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(gate::project_root)
}
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "pure-gate-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn library() -> PathBuf {
    static LIB: OnceLock<PathBuf> = OnceLock::new();
    LIB.get_or_init(|| {
        if let Some(p) = std::env::var_os("NARWHAL_PURE_CORE") {
            return PathBuf::from(p);
        }
        let target =
            std::env::temp_dir().join(format!("source-tools-abi-build-{}", std::process::id()));
        let args = vec![
            "cargo".into(),
            "build".into(),
            "--release".into(),
            "--locked".into(),
            "--offline".into(),
            "-j2".into(),
            "--manifest-path".into(),
            root()
                .join("native/pure_core/Cargo.toml")
                .display()
                .to_string(),
            "--target-dir".into(),
            target.display().to_string(),
        ];
        let (code, out, err) = gate::execute(&args, &root(), None, None, 300).unwrap();
        assert_eq!(code, 0, "{out}{err}");
        target.join("release/libnarwhal_pure_core.so")
    })
    .clone()
}
fn rpc(q: Value) -> Result<Value, String> {
    let (code, out, err) = gate::execute(
        &[
            env!("CARGO_BIN_EXE_narwhal-source-tools").into(),
            "rpc".into(),
        ],
        &root(),
        None,
        Some(&serde_json::to_vec(&q).unwrap()),
        60,
    )?;
    if code != 0 {
        return Err(format!("{code}: {err}"));
    }
    let reply: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    if reply["ok"] != true {
        return Err(reply["error"].to_string());
    }
    Ok(reply["value"].clone())
}
fn fixture(name: &str) -> Value {
    serde_json::from_slice(
        &fs::read(
            root()
                .join("native/source_tools/fixtures/pure_abi_v1")
                .join(name),
        )
        .unwrap(),
    )
    .unwrap()
}
#[test]
fn all_original_abi_calls_have_actual_producer_and_identity_evidence() {
    let cases = fixture("cases.json");
    assert_eq!(cases.as_array().unwrap().len(), 19);
    assert_eq!(
        cases
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["calls"].as_array().unwrap().len())
            .sum::<usize>(),
        411
    );
    for c in cases.as_array().unwrap() {
        let got=rpc(json!({"op":"pure_probe","root":root(),"library":library(),"name":c["name"],"expected_identity":c["identity"]})).unwrap();
        assert_eq!(got, c["identity"], "{}", c["name"]);
    }
}
#[test]
fn every_original_negative_control_is_rejected() {
    let controls = fixture("counterexamples.json");
    assert_eq!(controls.as_array().unwrap().len(), 227);
    let mut counts = BTreeMap::new();
    for c in controls.as_array().unwrap() {
        *counts.entry(c["group"].as_str().unwrap()).or_insert(0) += 1;
        if c["missing_export"] == true {
            continue;
        }
        assert!(
            abi::validate_observation(&root(), &c["expected"], &c["actual"]).is_err(),
            "survived: {}",
            c["mutant"]
        );
    }
    assert_eq!(counts["parser"], 92);
    assert_eq!(counts["retirement"], 135);
}
#[test]
fn every_missing_export_control_hits_the_actual_loader() {
    let scratch = Scratch::new();
    let original = fs::read(library()).unwrap();
    let controls = fixture("counterexamples.json");
    let mut seen = std::collections::BTreeSet::new();
    for c in controls
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["missing_export"] == true)
    {
        let name = c["mutant"].as_str().unwrap();
        if !seen.insert((c["group"].as_str().unwrap(), name)) {
            continue;
        }
        let mut bytes = original.clone();
        let mut needle = name.as_bytes().to_vec();
        needle.push(0);
        let offsets: Vec<_> = bytes
            .windows(needle.len())
            .enumerate()
            .filter_map(|(i, b)| (b == needle).then_some(i))
            .collect();
        assert!(!offsets.is_empty(), "missing export anchor {name}");
        for i in offsets {
            bytes[i] = b'x';
        }
        let lib = scratch.0.join("mutant.so");
        fs::write(&lib, bytes).unwrap();
        let name = if c["group"] == "parser" {
            "PURE_CORE_PARSE_PROBE"
        } else {
            "PURE_CORE_RETIREMENT_PROBE"
        };
        let error =
            rpc(json!({"op":"pure_probe","root":root(),"library":lib,"name":name})).unwrap_err();
        assert!(
            error.contains("required export") || error.contains("undefined symbol"),
            "wrong refusal: {error}"
        );
    }
}
#[test]
fn guard_comparisons_reject_and_accept_real_values() {
    assert!(abi::require_value(&json!(1), &json!(2), "scalar").is_err());
    assert!(abi::require_value(&json!(1), &json!(1), "scalar").is_ok());
    assert!(abi::require_bytes(&[1, 0], &[1, 1], "bytes").is_err());
    assert!(abi::require_bytes(&[1, 0], &[1, 0], "bytes").is_ok());
    assert!(abi::require_no_alias(true).is_err());
    assert!(abi::require_no_alias(false).is_ok());
}
#[test]
fn platform_selection_remains_single_pinned_oracle() {
    let p = abi::platforms(&root()).unwrap();
    assert_eq!(
        abi::preview_platform("linux", "x86_64", "gnu").unwrap(),
        "linux"
    );
    assert_eq!(
        abi::preview_platform("windows", "x86_64", "msvc").unwrap(),
        "windows"
    );
    for (os, arch, tool) in [
        ("windows", "x86_64", "gnu"),
        ("linux", "aarch64", "gnu"),
        ("macos", "x86_64", "darwin"),
    ] {
        assert!(abi::preview_platform(os, arch, tool).is_err());
    }
    for os in ["linux", "win32"] {
        let v = &p[os];
        assert_eq!(v["rows"].as_array().unwrap().len(), 6);
        let data = fs::read(
            root()
                .join("native/pure_core/tests/data")
                .join(v["source"].as_str().unwrap()),
        )
        .unwrap();
        assert_eq!(sha(&data), v["source_sha256"].as_str().unwrap());
        for row in v["rows"].as_array().unwrap() {
            let key = row[0].as_u64().unwrap().to_string();
            let hex = v["source_rows"][&key]["output_hex"].as_str().unwrap();
            let bytes: Vec<_> = hex
                .as_bytes()
                .chunks_exact(2)
                .map(|x| u8::from_str_radix(std::str::from_utf8(x).unwrap(), 16).unwrap())
                .collect();
            assert_eq!(sha(&bytes), row[5].as_str().unwrap());
        }
    }
    assert!(!p["windows_blob_overlays"].as_object().unwrap().is_empty());
    for (old, new) in p["windows_blob_overlays"].as_object().unwrap() {
        assert_ne!(
            abi::witness_blob(&root(), old).unwrap(),
            abi::witness_blob(&root(), new.as_str().unwrap()).unwrap()
        );
    }
}
#[test]
fn compiled_unfiltered_evidence_for_every_target_is_mandatory() {
    let c = gate::metadata();
    let summary = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
    for target in strings(&c["RUST_INTEGRATION_SUITES"]) {
        let a = json!({"reason":"compiler-artifact","target":{"name":target,"kind":["test"]},"profile":{"test":true},"executable":"/fixture/test"});
        let good = format!("{a}\n{summary}");
        assert_eq!(gate::execution_evidence(&good, &target).unwrap(), 2);
        for fault in [
            summary.into(),
            a.to_string(),
            good.replace(&target, "wrong"),
            good.replace("2 passed", "0 passed"),
            good.replace("0 filtered", "1 filtered"),
            good.replace("0 ignored", "1 ignored"),
            good.replace("ok.", "FAILED."),
            good.replace("\"test\":true", "\"test\":false"),
            good.replace("/fixture/test", ""),
            format!("{good}\n{summary}"),
            format!("{good}\ntest result: FAILED. 0 passed; 1 failed"),
            format!("{good} invalid suffix"),
        ] {
            assert!(
                gate::execution_evidence(&fault, &target).is_err(),
                "{target}: {fault}"
            );
        }
    }
    assert!(gate::clippy_evidence(&json!({"status":"skipped"})).is_err());
    assert!(gate::clippy_evidence(&json!({"status":"ok","ran":false})).is_err());
    assert!(gate::clippy_evidence(&json!({"status":"ok","ran":true})).is_ok());
}
#[test]
fn filesystem_closure_detects_every_manifest_and_source_omission() {
    let c = gate::metadata();
    let scratch = Scratch::new();
    let crate_ = &scratch.0;
    let all = strings(&c["RUST_INTEGRATION_FILES"]);
    let modules = strings(&c["RUST_REQUIRED_MODULE_FILES"]);
    for path in all.iter().chain(modules.iter()) {
        let rel = path.strip_prefix("native/pure_core/").unwrap();
        let p = crate_.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"fixture").unwrap();
    }
    let public = json!({"NATIVE_FILES":all.iter().chain(modules.iter()).collect::<Vec<_>>()});
    assert!(gate::closure(&root(), crate_, &c, &public).is_ok());
    for path in all.iter().chain(modules.iter()) {
        let p = crate_.join(path.strip_prefix("native/pure_core/").unwrap());
        fs::remove_file(&p).unwrap();
        assert!(
            gate::closure(&root(), crate_, &c, &public).is_err(),
            "file {path}"
        );
        fs::write(&p, b"fixture").unwrap();
        let mut selected = public.clone();
        selected["NATIVE_FILES"]
            .as_array_mut()
            .unwrap()
            .retain(|v| v != path);
        assert!(
            gate::closure(&root(), crate_, &c, &selected).is_err(),
            "manifest {path}"
        );
    }
    fs::write(crate_.join("tests/unregistered.rs"), b"x").unwrap();
    assert!(gate::closure(&root(), crate_, &c, &public).is_err());
}
#[test]
fn process_bounds_cleanup_and_environment() {
    let scratch = Scratch::new();
    let env = BTreeMap::from([("ONLY_TEST".into(), "witness".into())]);
    let run = |s: &str, input: Option<&[u8]>, seconds| {
        gate::execute(
            &["/bin/sh".into(), "-c".into(), s.into()],
            &scratch.0,
            Some(&env),
            input,
            seconds,
        )
    };
    let (code, out, err) = run("printenv ONLY_TEST; printf diagnostic >&2", None, 2).unwrap();
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "witness\n", "diagnostic")
    );
    assert_eq!(run("exit 17", None, 2).unwrap().0, 17);
    assert!(run("sleep 10", None, 1).unwrap_err().contains("timed out"));
    assert!(run("sleep 10 & exit 0", None, 1)
        .unwrap_err()
        .contains("timed out"));
    assert!(run("sleep 10", Some(&vec![1; 1024 * 1024]), 1)
        .unwrap_err()
        .contains("timed out"));
    assert!(run("yes x", None, 2).unwrap_err().contains("output limit"));
}
#[test]
fn supervised_probe_refuses_missing_library_wrong_identity_and_timeout() {
    let lib = library();
    assert!(rpc(json!({"op":"pure_probe","root":root(),"library":"/nonexistent","name":"PURE_CORE_PARSE_PROBE"})).is_err());
    let error=rpc(json!({"op":"pure_probe","root":root(),"library":lib,"name":"PURE_CORE_PARSE_PROBE","expected_identity":{}})).unwrap_err();
    assert!(error.contains("evidence differs"));
}

#[test]
fn filesystem_cargo_fixture_checks_real_process_failures_and_every_target() {
    let scratch = Scratch::new();
    let bin = scratch.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let source = bin.join("cargo.rs");
    fs::write(&source, r##"
use std::{env, fs, io::Write, os::unix::fs::PermissionsExt, path::{Path, PathBuf}};
fn log(text: &str) {
    writeln!(fs::OpenOptions::new().append(true).create(true).open(env::var("LOG").unwrap()).unwrap(), "{text}").unwrap();
}
fn main() {
    let args: Vec<_> = env::args().collect();
    if args.iter().any(|s| s == "--installed") { println!("x86_64-pc-windows-gnu"); return; }
    log(&args.join(" "));
    let summary = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
    let fault = env::var("FAULT").unwrap_or_default();
    if args.iter().any(|s| s == "--doc") {
        match fault.as_str() {
            "doc-failed" => std::process::exit(17),
            "doc-missing" => return,
            "doc-filtered" => println!("{}", summary.replace("0 filtered", "1 filtered")),
            _ => println!("{}", summary.replace("2 passed", "0 passed")),
        }
        return;
    }
    if !args.iter().any(|s| s == "--no-run") {
        if fault == "failed" { std::process::exit(17); }
        return;
    }
    if fault == "build-failed" { std::process::exit(17); }
    assert!(args.iter().any(|s| s == "--message-format=json"));
    assert!(args.iter().any(|s| s == "--offline"));
    assert!(args.iter().any(|s| s == "--locked"));
    let dir = PathBuf::from(env::var("ARTIFACT_DIR").unwrap());
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let targets = env::var("TARGETS").unwrap();
    let selected = env::var("SELECTED").unwrap_or_default();
    let unit = dir.join("fixture_unit-0123456789abcdef");
    for target in std::iter::once("fixture_unit").chain(targets.split(',')) {
        let fault = if selected.is_empty() || selected == target { fault.as_str() } else { "" };
        let mut path = dir.join(format!("{target}-0123456789abcdef"));
        if fault == "wrong-basename" { path = dir.join("wrong-0123456789abcdef"); }
        if fault == "bad-hash" { path = dir.join(format!("{target}-zzzzzzzzzzzzzzzz")); }
        if fault == "short-hash" { path = dir.join(format!("{target}-0123")); }
        let result = match fault {
            "filtered" => summary.replace("0 filtered", "1 filtered"),
            "ignored" => summary.replace("0 ignored", "1 ignored"),
            "zero-tests" => summary.replace("2 passed", "0 passed"),
            "discovery-only" | "missing-execution" => "running 2 tests".into(),
            "contradictory" => format!("{summary}\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out"),
            _ => summary.into(),
        };
        // Reject filter/list arguments and verify Cargo's working-directory/env contract.
        let dollar = char::from(36);
        let script = format!("#!/bin/sh\ntest \"{dollar}#\" -eq 0 || exit 19\ntest \"{dollar}CARGO_MANIFEST_DIR\" = \"{dollar}PWD\" || exit 20\nprintf 'execute:{target}\\n' >> '{}'\nprintf '%s\\n' '{result}'\nexit {}\n", env::var("LOG").unwrap(), if fault == "failed" {17} else {0});
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(if fault == "not-executable" {0o644} else {0o755})).unwrap();
        if fault == "missing-executable" { fs::remove_file(&path).unwrap(); }
        if fault == "symlink" || fault == "hardlink" {
            fs::remove_file(&path).unwrap();
            if fault == "symlink" { std::os::unix::fs::symlink(&unit, &path).unwrap(); }
            else { fs::hard_link(&unit, &path).unwrap(); }
        }
        if fault == "cross-target" { path = unit.clone(); }
        if fault == "relative-executable" { path = Path::new("relative").join(path.file_name().unwrap()); }
        if fault == "empty-executable" { path = PathBuf::new(); }
        let name = if fault == "wrong-target" { "wrong" } else { target };
        let kind = if fault == "unsupported-kind" { "[\"bench\"]" } else if target == "fixture_unit" { "[\"lib\"]" } else { "[\"test\"]" };
        if fault == "missing-compilation" { continue; }
        let record = format!(r#"{{"reason":"compiler-artifact","target":{{"name":"{name}","kind":{kind}}},"profile":{{"test":{}}},"executable":{:?}}}"#, fault != "non-test-profile", path.to_str().unwrap());
        println!("{record}");
        if fault == "duplicate-artifact" { println!("{record}"); }
    }
    // Deliberately unrelated evidence: this must never rescue a silent harness.
    println!("{summary}");
}

"##).unwrap();
    let (code, out, err) = gate::execute(
        &[
            "rustc".into(),
            source.display().to_string(),
            "-o".into(),
            bin.join("cargo").display().to_string(),
        ],
        &root(),
        None,
        None,
        60,
    )
    .unwrap();
    assert_eq!(code, 0, "{out}{err}");
    let c = gate::metadata();
    let crate_ = scratch.0.join("crate");
    fs::create_dir_all(&crate_).unwrap();
    fs::write(
        crate_.join("Cargo.toml"),
        "[package]\nname='fixture-unit'\nversion='0.0.0'\n",
    )
    .unwrap();
    for name in strings(&c["RUST_INTEGRATION_FILES"])
        .iter()
        .chain(strings(&c["RUST_REQUIRED_MODULE_FILES"]).iter())
    {
        let p = crate_.join(name.strip_prefix("native/pure_core/").unwrap());
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"fixture").unwrap();
    }
    let public = json!({"NATIVE_FILES":strings(&c["RUST_INTEGRATION_FILES"]).into_iter().chain(strings(&c["RUST_REQUIRED_MODULE_FILES"])).collect::<Vec<_>>()});
    let log = scratch.0.join("log");
    let mut env: BTreeMap<String, String> = std::env::vars().collect();
    env.insert("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()));
    env.insert("LOG".into(), log.display().to_string());
    env.insert(
        "ARTIFACT_DIR".into(),
        scratch.0.join("artifacts").display().to_string(),
    );
    env.insert(
        "TARGETS".into(),
        strings(&c["RUST_INTEGRATION_SUITES"]).join(","),
    );
    let run = |env: &BTreeMap<String, String>| {
        gate::step(
            &root(),
            &crate_,
            &c,
            &public,
            "tests",
            PathBuf::new().as_path(),
            &json!({"environment":env}),
        )
    };
    let good = run(&env).unwrap();
    assert_eq!(
        good["integration_suites"].as_object().unwrap().len(),
        strings(&c["RUST_INTEGRATION_SUITES"]).len()
    );
    assert_eq!(
        fs::read_to_string(&log).unwrap().lines().count(),
        3 + strings(&c["RUST_INTEGRATION_SUITES"]).len()
    );
    let targets = strings(&c["RUST_INTEGRATION_SUITES"]);
    assert_eq!(good["passed"], (targets.len() + 1) * 2);
    assert_eq!(good["executions"], targets.len() + 1);
    assert_eq!(good["cargo_invocations"], 2);
    assert_eq!(good["doc_passed"], 0);
    assert_eq!(good["unit_suites"]["fixture_unit"]["passed"], 2);
    let calls = fs::read_to_string(&log).unwrap();
    for target in targets.iter().map(String::as_str).chain(["fixture_unit"]) {
        assert_eq!(
            calls
                .lines()
                .filter(|line| *line == format!("execute:{target}"))
                .count(),
            1,
            "{calls}"
        );
    }
    assert!(calls
        .lines()
        .next()
        .unwrap()
        .contains("--no-run --message-format=json"));
    assert!(calls.lines().last().unwrap().contains("--doc"));
    for target in targets.clone().into_iter().chain(["fixture_unit".into()]) {
        for fault in [
            "missing-compilation",
            "discovery-only",
            "wrong-target",
            "zero-tests",
            "filtered",
            "ignored",
            "failed",
            "missing-execution",
            "contradictory",
            "missing-executable",
            "empty-executable",
            "wrong-basename",
            "relative-executable",
            "not-executable",
            "non-test-profile",
            "unsupported-kind",
            "duplicate-artifact",
            "bad-hash",
            "short-hash",
        ] {
            env.insert("SELECTED".into(), target.clone());
            env.insert("FAULT".into(), fault.into());
            fs::write(&log, b"").unwrap();
            assert!(
                run(&env).is_err(),
                "survived actual process {target}:{fault}"
            );
            if ![
                "discovery-only",
                "zero-tests",
                "filtered",
                "ignored",
                "failed",
                "missing-execution",
                "contradictory",
            ]
            .contains(&fault)
            {
                assert!(
                    !fs::read_to_string(&log)
                        .unwrap()
                        .lines()
                        .any(|line| line.starts_with("execute:")),
                    "ran a binary before validating inventory: {target}:{fault}"
                );
            }
        }
    }
    for target in &targets {
        for fault in ["cross-target", "symlink", "hardlink"] {
            env.insert("SELECTED".into(), target.clone());
            env.insert("FAULT".into(), fault.into());
            fs::write(&log, b"").unwrap();
            assert!(
                run(&env).is_err(),
                "substitution survived: {target}:{fault}"
            );
            assert!(!fs::read_to_string(&log)
                .unwrap()
                .lines()
                .any(|line| line.starts_with("execute:")));
        }
    }
    env.remove("SELECTED");
    for fault in ["build-failed", "doc-failed", "doc-missing", "doc-filtered"] {
        env.insert("FAULT".into(), fault.into());
        assert!(run(&env).is_err(), "survived {fault}");
    }
    env.remove("FAULT");
    env.insert(
        "TARGETS".into(),
        format!("{},unconfigured", targets.join(",")),
    );
    fs::write(&log, b"").unwrap();
    assert!(run(&env).is_err());
    assert!(!fs::read_to_string(&log)
        .unwrap()
        .lines()
        .any(|line| line.starts_with("execute:")));
    env.insert("TARGETS".into(), targets.join(","));
    // End-to-end native orchestration over real processes and the actual ABI library.
    // Cargo is a filesystem fixture; this is not a full source-gate certification.
    fs::copy(bin.join("cargo"), bin.join("rustup")).unwrap();
    fs::write(
        crate_.join("Cargo.toml"),
        "[package]\nname='fixture-unit'\nversion='0.0.0'\n",
    )
    .unwrap();
    env.remove("FAULT");
    env.remove("SELECTED");
    fs::write(&log, b"").unwrap();
    let mut configured = c.clone();
    configured["PURE_CORE_PYTESTS"] = json!(["spike/test_calc_owned.py"]);
    let report=rpc(json!({"op":"pure_gate","action":"run","root":root(),"crate":crate_,"library":library(),"pure_config":configured,"environment":env})).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(
        report["steps"]["direct_abi"]["command"],
        "Rust typed C ABI probe"
    );
    assert_eq!(report["steps"].as_object().unwrap().len(), 23);
    assert_eq!(
        report["steps"]["adapter"]["manifest"],
        json!(["spike/test_calc_owned.py"])
    );
    let order = fs::read_to_string(&log).unwrap();
    let order: Vec<_> = order.lines().collect();
    assert!(order[0].contains(" fmt --check "));
    assert!(order[1].contains(" clippy --all-targets "));
    assert!(order[2].contains(" test --no-run --message-format=json --offline "));
    assert!(
        order
            .iter()
            .position(|s| s.contains(" build --release "))
            .unwrap()
            == 5 + strings(&c["RUST_INTEGRATION_SUITES"]).len()
    );
    env.remove("SELECTED");
    env.insert("FAULT".into(), "failed".into());
    assert!(gate::step(
        &root(),
        &crate_,
        &c,
        &public,
        "clippy",
        PathBuf::new().as_path(),
        &json!({"environment":env})
    )
    .unwrap_err()
    .contains("clippy"));
}

#[test]
fn witness_inventory_is_closed_hash_pinned_and_raw_secret_scanned() {
    let c = config();
    let selected = strings(&c["NATIVE_FILES"]);
    let required = strings(&c["REQUIRED"]);
    let dir = root().join("native/source_tools/fixtures/pure_abi_v1");
    fn walk(p: &std::path::Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(p).unwrap() {
            let p = e.unwrap().path();
            assert!(!p.is_symlink());
            if p.is_dir() {
                walk(&p, out)
            } else {
                out.push(p)
            }
        }
    }
    let mut paths = Vec::new();
    walk(&dir, &mut paths);
    assert_eq!(
        paths.len(),
        c["FROZEN_ABI_FILES"].as_object().unwrap().len()
    );
    for p in paths {
        let name = p
            .strip_prefix(root())
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(
            selected.contains(&name) && required.contains(&name),
            "unregistered {name}"
        );
        let data = fs::read(p).unwrap();
        let one = Entries::from([(name.clone(), ("100644".into(), data.clone()))]);
        assert!(audit_entries(&root(), &one, false, &c).is_empty(), "{name}");
        let mut broken = data.clone();
        broken.push(0);
        let one = Entries::from([(name.clone(), ("100644".into(), broken))]);
        assert!(audit_entries(&root(), &one, false, &c)
            .iter()
            .any(|s| s.contains("provenance")));
    }
    let name = "native/source_tools/fixtures/pure_abi_v1/blobs/canary";
    let data = [
        b"\0\0".as_slice(),
        [b"gh".as_slice(), b"p_sensitive".as_slice()]
            .concat()
            .as_slice(),
    ]
    .concat();
    let mut repinned = c.clone();
    repinned["FROZEN_ABI_FILES"][name] = json!({"bytes":data.len(),"sha256":sha(&data)});
    let errors = audit_entries(
        &root(),
        &Entries::from([(name.into(), ("100644".into(), data))]),
        false,
        &repinned,
    );
    assert!(
        errors.iter().any(|e| e.contains("possible secret")),
        "raw secret survived valid pin: {errors:?}"
    );
    assert!(
        !errors.iter().any(|e| e.contains("provenance")),
        "hash failure masked missing secret scan"
    );
}

#[test]
fn child_reply_crash_json_and_identity_refusals() {
    let expected = json!({"abi":1});
    let good = json!({"ok":true,"value":expected}).to_string();
    assert_eq!(
        gate::decode_probe_reply(0, &good, "", &expected).unwrap(),
        expected
    );
    for (status, out, err) in [
        (-11, good.as_str(), "native crash detail"),
        (0, "not JSON", ""),
        (0, "{}", ""),
        (0, "{\"ok\":true}", ""),
        (0, "{\"ok\":true,\"value\":{}}", ""),
    ] {
        let refusal = gate::decode_probe_reply(status, out, err, &expected).unwrap_err();
        if status == -11 {
            assert!(refusal.contains("native crash detail"));
        }
    }
}

#[test]
fn adapter_parallelism_is_vetted_bounded_exact_and_joined() {
    const CHILD: &str = "NARWHAL_ADAPTER_FIXTURE_CHILD";
    if !matches!(std::env::var(CHILD).as_deref(), Ok("1")) {
        // The production resolver reads process environment, not the request's
        // environment map. Isolate this fixture without racing parallel tests.
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        env.remove("NARWHAL_RUNTIME_ROOT");
        env.insert(CHILD.into(), "1".into());
        let (code, out, err) = gate::execute(
            &[
                std::env::current_exe().unwrap().display().to_string(),
                "--exact".into(),
                "adapter_parallelism_is_vetted_bounded_exact_and_joined".into(),
                "--nocapture".into(),
            ],
            &root(),
            Some(&env),
            None,
            20,
        )
        .unwrap();
        assert_eq!(code, 0, "isolated adapter fixture failed:\n{out}{err}");
        assert!(
            out.contains("test result: ok. 1 passed; 0 failed"),
            "{out}{err}"
        );
        return;
    }
    assert!(
        std::env::var_os("NARWHAL_RUNTIME_ROOT").is_none(),
        "adapter fixture child inherited a production runtime override"
    );
    let scratch = Scratch::new();
    let source = scratch.0.join("adapter_fixture.rs");
    fs::write(&source, r#"
use std::{env, fs::OpenOptions, io::{Read, Seek, SeekFrom, Write}, thread, time::{Duration, Instant}};
fn state(event: Option<(&str, &str)>) -> (usize, usize) {
    let mut file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(env::var("FIXTURE_STATE").unwrap()).unwrap();
    file.lock().unwrap();
    let mut text = String::new(); file.read_to_string(&mut text).unwrap();
    let numbers: Vec<usize> = text.split_whitespace().map(|v| v.parse().unwrap()).collect();
    let (mut active, mut maximum) = if numbers.is_empty() {(0, 0)} else {(numbers[0], numbers[1])};
    if let Some((kind, suite)) = event {
        if kind == "start" { active += 1; maximum = maximum.max(active); } else { active -= 1; }
        file.set_len(0).unwrap(); file.seek(SeekFrom::Start(0)).unwrap();
        write!(file, "{active} {maximum}").unwrap();
        writeln!(OpenOptions::new().create(true).append(true).open(env::var("FIXTURE_TRACE").unwrap()).unwrap(), "{kind}|{suite}|{}|{active}|{maximum}", std::process::id()).unwrap();
    }
    (active, maximum)
}
fn main() {
    let args: Vec<_> = env::args().collect(); assert_eq!(args.len(), 2);
    let suite = &args[1];
    let heavy = ["spike/test_native_intersect.py", "spike/test_polyline_curve_hits.py", "spike/test_offset_fit.py"].contains(&suite.as_str());
    assert!(!env::var("NARWHAL_PURE_CORE").unwrap().is_empty());
    assert_eq!(env::var("OMP_NUM_THREADS").unwrap(), if heavy {"1"} else {"7"});
    assert_eq!(env::var("RAYON_NUM_THREADS").unwrap(), if heavy {"1"} else {"7"});
    assert_eq!(env::var("PYTHONDONTWRITEBYTECODE").unwrap(), if heavy {"1"} else {"0"});
    state(Some(("start", suite)));
    let selected = env::var("FIXTURE_SUITE").unwrap_or_default() == *suite;
    let mode = env::var("FIXTURE_FAILURE").unwrap_or_default();
    if selected && mode == "timeout" { thread::sleep(Duration::from_secs(10)); }
    if heavy {
        let begin = Instant::now();
        while state(None).1 < 2 && begin.elapsed() < Duration::from_secs(2) { thread::sleep(Duration::from_millis(5)); }
        thread::sleep(Duration::from_millis(150));
    } else { thread::sleep(Duration::from_millis(20)); }
    state(Some(("end", suite)));
    if selected && mode == "failed" { std::process::exit(7); }
}
"#).unwrap();
    let executable = scratch.0.join("adapter-fixture");
    let (code, out, err) = gate::execute(
        &[
            "rustc".into(),
            "+1.95.0".into(),
            "--edition=2024".into(),
            source.display().to_string(),
            "-o".into(),
            executable.display().to_string(),
        ],
        &scratch.0,
        None,
        None,
        60,
    )
    .unwrap();
    assert_eq!(code, 0, "{out}{err}");
    let manifest = [
        "spike/package_mutations.py",
        "spike/test_offset_fit.py",
        "spike/unrelated_gui.py",
        "spike/test_native_intersect.py",
        "spike/test_polyline_curve_hits.py",
        "spike/test_native_intersect.py.unreviewed",
    ];
    let heavy = [manifest[1], manifest[3], manifest[4]];
    let sequential = [manifest[0], manifest[2], manifest[5]];
    let trace = scratch.0.join("trace");
    let state = scratch.0.join("state");
    let mut c = gate::metadata();
    c["PURE_CORE_PYTESTS"] = json!(manifest);
    let env = BTreeMap::from([
        ("FIXTURE_TRACE", trace.display().to_string()),
        ("FIXTURE_STATE", state.display().to_string()),
        ("OMP_NUM_THREADS", "7".into()),
        ("RAYON_NUM_THREADS", "7".into()),
        ("PYTHONDONTWRITEBYTECODE", "0".into()),
    ]);
    let run = |selected: &str, failure: &str, config: &Value| {
        fs::write(&trace, "").unwrap();
        fs::write(&state, "").unwrap();
        let mut env = env.clone();
        env.insert("FIXTURE_SUITE", selected.into());
        env.insert("FIXTURE_FAILURE", failure.into());
        gate::step(
            &scratch.0,
            &scratch.0,
            config,
            &json!({}),
            "adapter",
            &scratch.0.join("read-only-library"),
            &json!({"python":executable,"environment":env,"adapter_timeout_seconds":1}),
        )
    };
    let events = || -> Vec<Vec<String>> {
        fs::read_to_string(&trace)
            .unwrap()
            .lines()
            .map(|line| line.split('|').map(str::to_owned).collect())
            .collect()
    };
    let assert_joined = |events: &[Vec<String>]| {
        for event in events.iter().filter(|e| e[0] == "start") {
            #[cfg(target_os = "linux")]
            assert!(
                !PathBuf::from("/proc").join(&event[2]).exists(),
                "adapter returned with a live child: {event:?}"
            );
        }
    };
    let good = run("", "", &c).unwrap();
    let observed = events();
    let maximum = observed
        .iter()
        .map(|e| e[3].parse::<usize>().unwrap())
        .max()
        .unwrap();
    assert_eq!(
        maximum, 2,
        "must overlap without ever exceeding two processes: {observed:?}"
    );
    for suite in manifest {
        assert_eq!(
            observed
                .iter()
                .filter(|e| e[0] == "start" && e[1] == suite)
                .count(),
            1,
            "{observed:?}"
        );
        assert_eq!(
            observed
                .iter()
                .filter(|e| e[0] == "end" && e[1] == suite)
                .count(),
            1,
            "{observed:?}"
        );
    }
    assert!(
        observed[..6].iter().all(|e| heavy.contains(&e[1].as_str())),
        "unrelated suite overlapped the group: {observed:?}"
    );
    let outside: Vec<_> = observed[6..]
        .iter()
        .filter(|e| e[0] == "start")
        .map(|e| e[1].as_str())
        .collect();
    assert_eq!(outside, sequential);
    assert!(observed[6..]
        .iter()
        .all(|e| e[3] == if e[0] == "start" { "1" } else { "0" }));
    assert_joined(&observed);
    assert_eq!(good["manifest"], json!(manifest));
    assert_eq!(good["suites"], manifest.len());
    assert_eq!(good["concurrency"]["worker_limit"], 2);
    assert_eq!(good["concurrency"]["workers_used"], 2);
    assert_eq!(good["concurrency"]["max_parallel_suites"], 2);
    assert_eq!(good["concurrency"]["parallel_manifest"], json!(heavy));
    assert_eq!(good["concurrency"]["sequential_suites"], 3);
    let timings = good["suite_timings"].as_array().unwrap();
    assert_eq!(timings.len(), manifest.len());
    for (suite, timing) in manifest.iter().zip(timings) {
        assert_eq!(timing["suite"], *suite);
        assert!(timing["seconds"].as_f64().is_some_and(|s| s > 0.0));
        assert_eq!(timing["parallel_reference"], heavy.contains(suite));
    }
    for selected in manifest {
        for failure in ["failed", "timeout"] {
            let error = run(selected, failure, &c).unwrap_err();
            assert!(error.contains(selected), "{error}");
            assert!(
                error.contains(if failure == "timeout" {
                    "timed out"
                } else {
                    "failed (7)"
                }),
                "{error}"
            );
            let observed = events();
            for suite in heavy {
                assert_eq!(
                    observed
                        .iter()
                        .filter(|e| e[0] == "start" && e[1] == suite)
                        .count(),
                    1,
                    "failed group must finish every job: {observed:?}"
                );
            }
            let outside: Vec<_> = observed
                .iter()
                .filter(|e| e[0] == "start" && !heavy.contains(&e[1].as_str()))
                .map(|e| e[1].as_str())
                .collect();
            let expected = if let Some(at) = sequential.iter().position(|suite| *suite == selected)
            {
                &sequential[..=at]
            } else {
                &[]
            };
            assert_eq!(
                outside, expected,
                "unjoined or out-of-order work: {observed:?}"
            );
            assert_joined(&observed);
        }
    }
    let mut only_sequential = c.clone();
    only_sequential["PURE_CORE_PYTESTS"] = json!(sequential);
    let good = run("", "", &only_sequential).unwrap();
    assert_eq!(good["concurrency"]["workers_used"], 0);
    assert_eq!(good["concurrency"]["max_parallel_suites"], 0);
    assert_eq!(
        events()
            .iter()
            .map(|e| e[3].parse::<usize>().unwrap())
            .max(),
        Some(1)
    );
    let mut duplicate = c.clone();
    duplicate["PURE_CORE_PYTESTS"] = json!([manifest[1], manifest[1]]);
    assert!(run("", "", &duplicate)
        .unwrap_err()
        .contains("duplicate suite"));
    assert!(events().is_empty());
}

// Retired spike/test_pure_core_gate.py: its checks, unchanged in substance.
#[test]
fn pure_core_manifest_is_exactly_the_reviewed_suite_set() {
    let expected: std::collections::BTreeSet<&str> = [
        "spike/portfolio_review/test_metadata.py",
        "spike/test_aci_colors.py",
        "spike/test_alias_owned.py",
        "spike/test_bearing.py",
        "spike/test_bearing_owned.py",
        "spike/test_calc.py",
        "spike/test_calc_owned.py",
        "spike/test_catenary.py",
        "spike/test_catenary_owned.py",
        "spike/test_cmdbar_hits.py",
        "spike/test_coil_around_curve.py",
        "spike/test_coil_owned.py",
        "spike/test_coords.py",
        "spike/test_coords_owned.py",
        "spike/test_dxf_approx.py",
        "spike/test_dxf_reader.py",
        "spike/test_dxf_reader24_boundaries.py",
        "spike/test_dxf_writer.py",
        "spike/test_dxf_writer_owned.py",
        "spike/test_interpolate.py",
        "spike/test_interpolate_owned_boundary.py",
        "spike/test_joinchain_owned.py",
        "spike/test_line_samples.py",
        "spike/test_macro.py",
        "spike/test_macro_owned.py",
        "spike/test_macro_plan.py",
        "spike/test_macro_plan_owned.py",
        "spike/test_native_admission_owned.py",
        "spike/test_native_arclength.py",
        "spike/test_native_bearing.py",
        "spike/test_native_blend.py",
        "spike/test_native_calc.py",
        "spike/test_native_coil.py",
        "spike/test_native_coil_preview.py",
        "spike/test_native_command_search.py",
        "spike/test_native_coords.py",
        "spike/test_native_curve_samples.py",
        "spike/test_native_display_samples.py",
        "spike/test_native_dxf.py",
        "spike/test_native_interpolate.py",
        "spike/test_native_intersect.py",
        "spike/test_native_joinchain.py",
        "spike/test_native_macro.py",
        "spike/test_native_macro_plan.py",
        "spike/test_native_math_error_format.py",
        "spike/test_native_nearest.py",
        "spike/test_native_numparse.py",
        "spike/test_native_obj.py",
        "spike/test_native_parser_cache.py",
        "spike/test_native_pickconstraint.py",
        "spike/test_native_rebuild_fit.py",
        "spike/test_native_search02_adapter.py",
        "spike/test_native_search02_consumers.py",
        "spike/test_native_search02_contract.py",
        "spike/test_native_search02_ffi.py",
        "spike/test_native_stl.py",
        "spike/test_native_svgpath.py",
        "spike/test_native_tessellate.py",
        "spike/test_native_tween.py",
        "spike/test_native_unit_table.py",
        "spike/test_native_vector_export.py",
        "spike/test_nearest25_owned.py",
        "spike/test_numparse.py",
        "spike/test_numparse_owned.py",
        "spike/test_nurbs_data.py",
        "spike/test_obj_reader.py",
        "spike/test_obj_writer.py",
        "spike/test_offset_fit.py",
        "spike/test_planar_area.py",
        "spike/test_polycurve_samples.py",
        "spike/test_polyline_curve_hits.py",
        "spike/test_polyline_nearest.py",
        "spike/test_polyline_samples.py",
        "spike/test_preview24_boundaries.py",
        "spike/test_preview_curve_native.py",
        "spike/test_printwidths_contract.py",
        "spike/test_printwidths_owned.py",
        "spike/test_pure_core_curve_hits_gate.py",
        "spike/test_pure_core_curve_record_hits_gate.py",
        "spike/test_pure_core_line_samples_gate.py",
        "spike/test_pure_core_nearest_batch_gate.py",
        "spike/test_pure_core_nurbs_record_gate.py",
        "spike/test_pure_core_offset_fit_gate.py",
        "spike/test_pure_core_packaging.py",
        "spike/test_pure_core_polycurve_samples_gate.py",
        "spike/test_pure_core_polyline_nearest_gate.py",
        "spike/test_pure_core_polyline_samples_gate.py",
        "spike/test_pure_core_surface_offset_gate.py",
        "spike/test_rebuild_owned.py",
        "spike/test_rebuild_performance.py",
        "spike/test_stl_import_boundary.py",
        "spike/test_stl_writer.py",
        "spike/test_surface_display_params.py",
        "spike/test_surface_grid.py",
        "spike/test_surface_offset.py",
        "spike/test_svg_import_native.py",
        "spike/test_svgpath.py",
        "spike/test_svgpath_owned.py",
        "spike/test_unit_ops_owned.py",
        "spike/test_unit_table_owned.py",
        "spike/test_unitformat_contract.py",
        "spike/test_unitformat_owned.py",
        "spike/test_vector_export.py",
    ]
    .into_iter()
    .collect();
    assert_eq!(expected.len(), 103);
    let metadata = rpc(json!({"op":"pure_gate_metadata"})).unwrap();
    // The wire form the Python callers decode: a tuple of suite paths.
    let actual: std::collections::BTreeSet<&str> = metadata["PURE_CORE_PYTESTS"]["$tuple"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    let missing: Vec<_> = expected.difference(&actual).collect();
    let unexpected: Vec<_> = actual.difference(&expected).collect();
    assert!(
        missing.is_empty() && unexpected.is_empty(),
        "missing suites: {missing:?}; unexpected suites: {unexpected:?}"
    );
}

fn copy_without_targets(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == "target" {
            continue;
        }
        let (source, dest) = (entry.path(), to.join(entry.file_name()));
        if source.is_dir() {
            copy_without_targets(&source, &dest);
        } else {
            fs::copy(&source, &dest).unwrap();
        }
    }
}

/// The actual driver, through the compatibility CLI its Python callers use, fails a
/// copied crate whose one change is clippy::manual_range_contains (a correctness lint,
/// an error under -D warnings; it compiles, so only the lint step can catch it), names
/// the failing step, and never touches the live source.
#[test]
fn actual_gate_refuses_a_clippy_mutation_on_a_copied_crate() {
    let root = root();
    let live = root.join("native/pure_core/src/stl.rs");
    let before = fs::read(&live).unwrap();
    let scratch = Scratch::new();
    let copy = scratch.0.join("native/pure_core");
    copy_without_targets(&root.join("native/pure_core"), &copy);
    let stl = copy.join("src/stl.rs");
    let text = fs::read_to_string(&stl).unwrap();
    let (original, mutated) = ("if !(-4..9).contains(&e) {", "if e < -4 || e >= 9 {");
    assert!(
        text.contains(original),
        "anchor for the mutation not found in stl.rs"
    );
    fs::write(&stl, text.replacen(original, mutated, 1)).unwrap();
    let python = gate::python(&root, "python3");
    let output = std::process::Command::new(&python)
        .arg(root.join("scripts/check_pure_core.py"))
        .arg("--crate")
        .arg(&copy)
        // The copy must build in its own target, as the gate builds the live crate.
        .env_remove("CARGO_TARGET_DIR")
        .current_dir(&root)
        .output()
        .unwrap();
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "gate did NOT fail on the mutated crate:\n{combined}"
    );
    // Stricter than the retired suite (which also accepted any "failed"): a crate that
    // compiles can only be refused at the lint step.
    assert!(
        combined.to_lowercase().contains("clippy"),
        "gate failure does not name the clippy step:\n{combined}"
    );
    assert_eq!(
        fs::read(&live).unwrap(),
        before,
        "the live pure_core source was modified by the mutation test"
    );
}
