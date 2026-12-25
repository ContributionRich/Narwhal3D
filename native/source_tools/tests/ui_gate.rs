use narwhal_source_tools::ui_gate::{
    abi_only, build_gate, check_memavailable_kb, expected_identity, heavy_build_lock_path,
    parse_args, run_cli_with_host, source_inventory, ui_core_exports, ui_core_required_source,
    verify_library, GateHost, UI_CORE_LIBRARY_LINUX, UI_CORE_SOURCE_RECEIPT,
};
use serde_json::{json, Value};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-ui-gate-{tag}-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct RecordedCall {
    step: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
}

type AfterHook = Box<dyn Fn(&str) + Send + Sync>;

struct FakeHost {
    library: PathBuf,
    calls: Mutex<Vec<RecordedCall>>,
    slots: Mutex<usize>,
    fail_step: Option<String>,
    probe_override: Option<Result<Value, String>>,
    fail_replace: bool,
    after: Option<AfterHook>,
}

impl FakeHost {
    fn new(library: PathBuf) -> Self {
        Self {
            library,
            calls: Mutex::new(Vec::new()),
            slots: Mutex::new(0),
            fail_step: None,
            probe_override: None,
            fail_replace: false,
            after: None,
        }
    }
    fn steps(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.step.clone())
            .collect()
    }
    fn slot_count(&self) -> usize {
        *self.slots.lock().unwrap()
    }
}

impl GateHost for FakeHost {
    fn check_platform(&self) -> Result<(), String> {
        Ok(())
    }
    fn acquire_build_slot(&self) -> Result<Box<dyn Any>, String> {
        *self.slots.lock().unwrap() += 1;
        Ok(Box::new(()))
    }
    fn run_cargo(
        &self,
        step: &str,
        args: &[String],
        _cwd: &Path,
        env: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        self.calls.lock().unwrap().push(RecordedCall {
            step: step.into(),
            args: args.to_vec(),
            env: env.clone(),
        });
        if self.fail_step.as_deref() == Some(step) {
            return Err(format!("injected cargo failure at {step}"));
        }
        if step == "build" {
            if let Some(parent) = self.library.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&self.library, b"new synthetic binary").unwrap();
        }
        if let Some(hook) = &self.after {
            hook(step);
        }
        Ok(())
    }
    fn probe_abi(&self, _library: &Path) -> Result<Value, String> {
        self.calls.lock().unwrap().push(RecordedCall {
            step: "abi".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        });
        if self.fail_step.as_deref() == Some("abi") {
            return Err("injected abi failure".into());
        }
        let res = match &self.probe_override {
            Some(r) => r.clone(),
            None => Ok(expected_identity()),
        };
        if let Some(hook) = &self.after {
            hook("abi");
        }
        res
    }
    fn atomic_replace(&self, from: &Path, to: &Path) -> Result<(), String> {
        if self.fail_replace {
            return Err("injected atomic replace failure".into());
        }
        fs::rename(from, to).map_err(|e| e.to_string())
    }
}

struct Fixture {
    _scratch: Scratch,
    root: PathBuf,
    crate_dir: PathBuf,
    target: PathBuf,
    library: PathBuf,
    manifest: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let scratch = Scratch::new(tag);
        let root = scratch.0.join("source");
        let target = scratch.0.join("target");
        let crate_dir = root.join("native/ui_core");
        for name in ui_core_required_source() {
            let p = crate_dir.join(&name);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&p, format!("synthetic {name}")).unwrap();
        }
        let library = target.join("release").join(UI_CORE_LIBRARY_LINUX);
        let manifest = target.join("release").join(UI_CORE_SOURCE_RECEIPT);
        Self {
            _scratch: scratch,
            root,
            crate_dir,
            target,
            library,
            manifest,
        }
    }
    fn write_valid_receipt(&self) -> Value {
        fs::create_dir_all(self.library.parent().unwrap()).unwrap();
        fs::write(&self.library, b"synthetic binary").unwrap();
        let inputs = source_inventory(&self.root).unwrap();
        let sha256 = narwhal_source_tools::ui_gate::file_digest(&self.library).unwrap();
        let receipt = json!({ "inputs": inputs, "sha256": sha256 });
        fs::write(
            &self.manifest,
            serde_json::to_string_pretty(&receipt).unwrap(),
        )
        .unwrap();
        receipt
    }
}

#[test]
fn build_order_resources_and_manifest() {
    let f = Fixture::new("order");
    let host = FakeHost::new(f.library.clone());
    let (library, identity) = build_gate(&f.root, &f.target, &host).unwrap();
    assert_eq!(host.steps(), ["fmt", "clippy", "test", "build", "abi"]);
    assert_eq!(identity, expected_identity());
    assert_eq!(library, f.library);
    assert_eq!(host.slot_count(), 1);
    let manifest: Value = serde_json::from_str(&fs::read_to_string(&f.manifest).unwrap()).unwrap();
    assert_eq!(
        manifest,
        json!({
            "inputs": source_inventory(&f.root).unwrap(),
            "sha256": narwhal_source_tools::ui_gate::file_digest(&library).unwrap(),
        })
    );
    let calls = host.calls.lock().unwrap();
    for call in &calls[..4] {
        assert!(call.args.contains(&"180s".to_string()));
        assert!(call.args.contains(&"+1.95.0".to_string()));
        assert_eq!(
            call.env.get("CARGO_BUILD_JOBS").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            call.env.get("CARGO_INCREMENTAL").map(String::as_str),
            Some("0")
        );
        assert!(!call.env.contains_key("CARGO_BUILD_TARGET"));
        let tmpdir = PathBuf::from(call.env.get("TMPDIR").unwrap());
        assert_eq!(tmpdir.parent(), f.target.parent());
        if call.step != "fmt" {
            for flag in ["--locked", "--offline", "--target-dir"] {
                assert!(call.args.contains(&flag.to_string()), "missing {flag}");
            }
            let j_pos = call.args.iter().position(|a| a == "-j").unwrap();
            assert_eq!(call.args[j_pos + 1], "1");
        }
        if call.step == "clippy" {
            let n = call.args.len();
            assert_eq!(&call.args[n - 3..], ["--", "-D", "warnings"]);
            assert!(call.args.contains(&"--all-targets".to_string()));
        }
    }
    assert!(!f.root.join("artifacts").exists());
    assert!(!f.root.join("narwhal3d").exists());
}

#[test]
fn all_failed_steps_invalidate_receipt() {
    for step in ["fmt", "clippy", "test", "build", "abi"] {
        let f = Fixture::new(&format!("fail-{step}"));
        f.write_valid_receipt();
        let mut host = FakeHost::new(f.library.clone());
        host.fail_step = Some(step.into());
        assert!(build_gate(&f.root, &f.target, &host).is_err(), "{step}");
        assert!(!f.manifest.exists(), "receipt survived failure of {step}");
    }
}

#[test]
fn every_missing_export_and_wrong_abi_state_rejected() {
    let exports = ui_core_exports();
    let unique: BTreeSet<&str> = exports.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), exports.len());

    let mut bad_identities: Vec<Value> = vec![
        {
            let mut v = expected_identity();
            v["editor_abi"] = json!(2);
            v
        },
        {
            let mut v = expected_identity();
            v["popup_abi"] = json!(2);
            v
        },
        {
            let mut v = expected_identity();
            v["state_bytes"] = json!(96);
            v
        },
        {
            let mut v = expected_identity();
            v["transcript_abi"] = json!(2);
            v
        },
        {
            let mut v = expected_identity();
            v["transcript_capabilities"] = json!(3);
            v
        },
        {
            let mut v = expected_identity();
            v["transcript_request_bytes"] = json!(48);
            v
        },
        {
            let mut v = expected_identity();
            v["transcript_reply_bytes"] = json!(64);
            v
        },
        {
            let mut v = expected_identity();
            v["content_abi"] = json!(2);
            v
        },
    ];
    for missing in &exports {
        let mut v = expected_identity();
        let reduced: Vec<&str> = exports
            .iter()
            .map(String::as_str)
            .filter(|e| e != missing)
            .collect();
        v["exports"] = json!(reduced);
        bad_identities.push(v);
    }

    let f = Fixture::new("bad-ids");
    for (idx, bad) in bad_identities.into_iter().enumerate() {
        let _ = fs::remove_file(&f.manifest);
        let mut host = FakeHost::new(f.library.clone());
        host.probe_override = Some(Ok(bad));
        assert!(build_gate(&f.root, &f.target, &host).is_err(), "case {idx}");
        assert!(!f.manifest.exists(), "case {idx} published manifest");
    }
    for fault in ["append", "bytes", "release", "close", "huge-bytes"] {
        let _ = fs::remove_file(&f.manifest);
        let mut host = FakeHost::new(f.library.clone());
        host.probe_override = Some(Err(format!("transcript fault: {fault}")));
        assert!(build_gate(&f.root, &f.target, &host).is_err(), "{fault}");
        assert!(!f.manifest.exists(), "{fault} published manifest");
    }
}

/// Reconciled with main's 7693ca1c: the gate, the Linux release builder and the
/// executed probe all read ONE contract (`release_ui_core.json`). A second copy of the
/// export or source lists anywhere must fail here rather than drift quietly.
#[test]
fn gate_contract_is_the_release_contract() {
    let root = narwhal_source_tools::pure_gate::project_root();
    let contract: Value = serde_json::from_str(
        &fs::read_to_string(root.join("native/source_tools/src/release_ui_core.json")).unwrap(),
    )
    .unwrap();
    let strings = |key: &str| -> Vec<String> {
        contract[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ui_core_exports(), strings("exports"));
    assert_eq!(ui_core_required_source(), strings("required_source"));
    let mut identity = contract["identity"].clone();
    identity["exports"] = json!(strings("exports"));
    assert_eq!(expected_identity(), identity);
    let builder = fs::read_to_string(root.join("scripts/build_linux_native.py")).unwrap();
    assert!(builder.contains("native/source_tools/src/release_ui_core.json"));
    assert!(builder.contains(r#"UI_CORE_EXPORTS = tuple(_UI_CORE_CONTRACT["exports"])"#));
    assert!(builder
        .contains(r#"UI_CORE_REQUIRED_SOURCE = tuple(_UI_CORE_CONTRACT["required_source"])"#));
    // Every panel ABI the executed probe checks is a required export.
    let exports: BTreeSet<String> = ui_core_exports().into_iter().collect();
    for (symbol, _) in narwhal_source_tools::ui_core_probe::PANEL_ABIS {
        assert!(exports.contains(symbol), "{symbol} probed but not exported");
    }
}

#[test]
fn source_and_binary_drift_during_build() {
    for kind in ["edit", "add", "delete", "binary"] {
        let f = Fixture::new(&format!("drift-{kind}"));
        let crate_dir = f.crate_dir.clone();
        let lib = f.library.clone();
        let kind_s = kind.to_string();
        let mut host = FakeHost::new(f.library.clone());
        host.after = Some(Box::new(move |step| {
            if step == "abi" {
                match kind_s.as_str() {
                    "edit" => fs::write(crate_dir.join("src/editor.rs"), "changed").unwrap(),
                    "delete" => fs::remove_file(crate_dir.join("src/editor.rs")).unwrap(),
                    "add" => fs::write(crate_dir.join("src/new.rs"), "new").unwrap(),
                    _ => fs::write(&lib, b"changed").unwrap(),
                }
            }
        }));
        assert!(build_gate(&f.root, &f.target, &host).is_err(), "{kind}");
        assert!(!f.manifest.exists(), "{kind} published manifest");
    }
}

#[test]
fn inventory_complete_and_ignores_only_build_caches() {
    let f = Fixture::new("inv");
    let before = source_inventory(&f.root).unwrap();
    assert_eq!(before.len(), ui_core_required_source().len());
    for name in [
        "EXTRA.md",
        "EXTRA2.md",
        "extra_generator.py",
        "src/extra_tests.rs",
    ] {
        fs::write(f.crate_dir.join(name), "input").unwrap();
    }
    let after = source_inventory(&f.root).unwrap();
    assert_eq!(after.len(), before.len() + 4);
    for name in [
        "target/ignored.rs",
        "__pycache__/ignored.pyc",
        ".git/ignored",
    ] {
        let p = f.crate_dir.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "ignored").unwrap();
    }
    assert_eq!(after, source_inventory(&f.root).unwrap());
}

#[test]
fn every_required_source_is_mandatory_even_with_rehashed_receipt() {
    for required_transcript in [
        "TRANSCRIPT.md",
        "transcript_unicode.py",
        "src/transcript.rs",
        "src/transcript_ffi.rs",
        "src/transcript_tests.rs",
    ] {
        assert!(ui_core_required_source()
            .iter()
            .any(|n| n == required_transcript));
    }
    let f = Fixture::new("req-all");
    let base_receipt = f.write_valid_receipt();
    for name in ui_core_required_source() {
        let target_file = f.crate_dir.join(&name);
        let saved = fs::read(&target_file).unwrap();
        let mut receipt = base_receipt.clone();
        fs::remove_file(&target_file).unwrap();
        receipt["inputs"]
            .as_object_mut()
            .unwrap()
            .remove(&format!("native/ui_core/{name}"));
        fs::write(&f.manifest, serde_json::to_string_pretty(&receipt).unwrap()).unwrap();
        let host = FakeHost::new(f.library.clone());
        assert!(
            verify_library(&f.root, &f.library, &host).is_err(),
            "{name}"
        );
        assert!(build_gate(&f.root, &f.target, &host).is_err(), "{name}");
        assert!(host.steps().is_empty());
        assert_eq!(host.slot_count(), 0);
        fs::write(&target_file, saved).unwrap();
    }
}

#[test]
fn missing_source_cannot_pass_even_with_empty_receipt() {
    for empty in [false, true] {
        let f = Fixture::new(if empty { "empty-dir" } else { "absent-dir" });
        let mut receipt = f.write_valid_receipt();
        fs::remove_dir_all(&f.crate_dir).unwrap();
        if empty {
            fs::create_dir_all(&f.crate_dir).unwrap();
        }
        receipt["inputs"] = json!({});
        fs::write(&f.manifest, serde_json::to_string_pretty(&receipt).unwrap()).unwrap();
        let host = FakeHost::new(f.library.clone());
        assert!(verify_library(&f.root, &f.library, &host).is_err());
        assert!(build_gate(&f.root, &f.target, &host).is_err());
        assert!(host.steps().is_empty());
        assert_eq!(host.slot_count(), 0);
    }
}

#[test]
fn bad_receipts_never_repaired_or_probed() {
    let cases: [Option<&str>; 6] = [
        None,
        Some("{broken"),
        Some("{}"),
        Some("[]"),
        Some("null"),
        Some(r#"{"inputs":{},"sha256":"wrong"}"#),
    ];
    for (idx, body) in cases.into_iter().enumerate() {
        let f = Fixture::new(&format!("bad-rec-{idx}"));
        f.write_valid_receipt();
        match body {
            None => fs::remove_file(&f.manifest).unwrap(),
            Some(text) => fs::write(&f.manifest, text).unwrap(),
        }
        let host = FakeHost::new(f.library.clone());
        assert!(verify_library(&f.root, &f.library, &host).is_err());
        assert!(host.steps().is_empty());
        let observed = f
            .manifest
            .exists()
            .then(|| fs::read_to_string(&f.manifest).unwrap());
        assert_eq!(observed.as_deref(), body);
    }
}

#[test]
fn stale_source_and_binary_receipts_rejected() {
    for kind in ["source", "binary", "extra"] {
        let f = Fixture::new(&format!("stale-{kind}"));
        let mut receipt = f.write_valid_receipt();
        match kind {
            "source" => fs::write(f.crate_dir.join("src/popup.rs"), "changed").unwrap(),
            "binary" => fs::write(&f.library, b"changed").unwrap(),
            _ => {
                receipt["claimed_pass"] = json!(true);
                fs::write(&f.manifest, serde_json::to_string_pretty(&receipt).unwrap()).unwrap();
            }
        }
        let host = FakeHost::new(f.library.clone());
        assert!(
            verify_library(&f.root, &f.library, &host).is_err(),
            "{kind}"
        );
        assert!(host.steps().is_empty());
    }
}

#[test]
fn verify_runs_probe_without_build_or_writes() {
    let f = Fixture::new("verify-ok");
    f.write_valid_receipt();
    let before = fs::read(&f.manifest).unwrap();
    let host = FakeHost::new(f.library.clone());
    let id = verify_library(&f.root, &f.library, &host).unwrap();
    assert_eq!(id["popup_abi"], 1);
    assert_eq!(host.steps(), ["abi"]);
    assert_eq!(fs::read(&f.manifest).unwrap(), before);
    assert_eq!(host.slot_count(), 0);
}

#[test]
fn verify_drift_rejected() {
    for kind in ["source", "binary", "receipt"] {
        let f = Fixture::new(&format!("vdrift-{kind}"));
        f.write_valid_receipt();
        let target_path = match kind {
            "source" => f.crate_dir.join("src/popup.rs"),
            "binary" => f.library.clone(),
            _ => f.manifest.clone(),
        };
        let mut host = FakeHost::new(f.library.clone());
        host.after = Some(Box::new(move |_| {
            fs::write(&target_path, "{}").unwrap();
        }));
        assert!(
            verify_library(&f.root, &f.library, &host).is_err(),
            "verify missed {kind} drift"
        );
    }
}

#[test]
fn in_checkout_targets_refused_before_lock() {
    let f = Fixture::new("in-checkout");
    let host = FakeHost::new(f.library.clone());
    for target in [
        f.root.clone(),
        f.crate_dir.join("target"),
        f.root.parent().unwrap().to_path_buf(),
    ] {
        assert!(build_gate(&f.root, &target, &host).is_err());
    }
    assert_eq!(host.slot_count(), 0);
    assert!(host.steps().is_empty());
}

#[test]
fn atomic_receipt_failure_does_not_publish() {
    let f = Fixture::new("atomic");
    f.write_valid_receipt();
    let mut host = FakeHost::new(f.library.clone());
    host.fail_replace = true;
    assert!(build_gate(&f.root, &f.target, &host).is_err());
    let entries: Vec<PathBuf> = fs::read_dir(f.library.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(entries, vec![f.library]);
}

#[test]
fn abi_only_explicitly_unqualified_and_source_free() {
    let f = Fixture::new("abi-only");
    f.write_valid_receipt();
    fs::remove_dir_all(&f.root).unwrap();
    let garbage = "bad manifest intentionally ignored ONLY for ABI-only";
    fs::write(&f.manifest, garbage).unwrap();
    let host = FakeHost::new(f.library.clone());
    let out = run_cli_with_host(
        &[
            "--source-root".into(),
            f.root.to_string_lossy().into_owned(),
            "--library".into(),
            f.library.to_string_lossy().into_owned(),
            "--abi-only".into(),
        ],
        &host,
    )
    .unwrap();
    assert!(out.contains("source NOT qualified"), "{out}");
    assert!(!out.contains("SOURCE GATE PASSED"), "{out}");
    assert_eq!(fs::read_to_string(&f.manifest).unwrap(), garbage);
    assert_eq!(host.steps(), ["abi"]);
    assert_eq!(host.slot_count(), 0);

    // Binary drift during abi_only must still be refused.
    let lib = f.library.clone();
    let mut drift_host = FakeHost::new(f.library.clone());
    drift_host.after = Some(Box::new(move |_| {
        fs::write(&lib, b"mutated during abi probe").unwrap();
    }));
    assert!(abi_only(&f.library, &drift_host).is_err());
}

#[test]
fn cli_build_verify_and_incompatible_flags() {
    let f = Fixture::new("cli");
    let host = FakeHost::new(f.library.clone());
    let out = run_cli_with_host(
        &[
            "--source-root".into(),
            f.root.to_string_lossy().into_owned(),
            "--target-dir".into(),
            f.target.to_string_lossy().into_owned(),
        ],
        &host,
    )
    .unwrap();
    assert!(out.contains("SOURCE GATE PASSED"), "{out}");
    let out = run_cli_with_host(
        &[
            "--source-root".into(),
            f.root.to_string_lossy().into_owned(),
            "--library".into(),
            f.library.to_string_lossy().into_owned(),
        ],
        &host,
    )
    .unwrap();
    assert!(out.contains("build/tests not rerun"), "{out}");

    for bad in [
        vec!["--abi-only".to_string()],
        vec![
            "--library".to_string(),
            f.library.to_string_lossy().into_owned(),
            "--target-dir".to_string(),
            f.target.to_string_lossy().into_owned(),
        ],
        vec!["--stage-dev".to_string()],
    ] {
        assert!(parse_args(&bad, f.root.clone()).is_err(), "{bad:?}");
    }
}

#[test]
fn memory_admission_thresholds() {
    assert!(check_memavailable_kb("MemAvailable: 1048576 kB\n").is_err());
    assert_eq!(
        check_memavailable_kb("MemAvailable: 8388608 kB\n").unwrap(),
        8_388_608
    );
    assert!(check_memavailable_kb("MemTotal: 16777216 kB\n").is_err());
}

#[test]
fn heavy_build_lock_path_ignores_empty_and_tmpdir() {
    use std::ffi::OsStr;
    assert_eq!(
        heavy_build_lock_path(None),
        PathBuf::from("/tmp").join("narwhal3d-heavy-build.lock")
    );
    assert_eq!(
        heavy_build_lock_path(Some(OsStr::new(""))),
        PathBuf::from("/tmp").join("narwhal3d-heavy-build.lock")
    );
    assert_eq!(
        heavy_build_lock_path(Some(OsStr::new("/var/tmp/custom-locks"))),
        PathBuf::from("/var/tmp/custom-locks").join("narwhal3d-heavy-build.lock")
    );
}

#[cfg(unix)]
#[test]
fn symlinks_refused() {
    use std::os::unix::fs::symlink;
    for kind in ["source_file", "source_dir", "crate", "manifest", "library"] {
        let f = Fixture::new(&format!("sym-{kind}"));
        f.write_valid_receipt();
        let path = match kind {
            "source_file" => f.crate_dir.join("src/editor.rs"),
            "source_dir" => f.crate_dir.join("src"),
            "crate" => f.crate_dir.clone(),
            "manifest" => f.manifest.clone(),
            _ => f.library.clone(),
        };
        let moved = path.with_file_name(format!(
            "{}-real",
            path.file_name().unwrap().to_string_lossy()
        ));
        fs::rename(&path, &moved).unwrap();
        symlink(&moved, &path).unwrap();
        if matches!(kind, "source_file" | "source_dir" | "crate") {
            assert!(source_inventory(&f.root).is_err(), "{kind}");
        }
        let host = FakeHost::new(f.library.clone());
        assert!(
            verify_library(&f.root, &f.library, &host).is_err(),
            "{kind}"
        );
    }
}

#[test]
fn run_tests_ui_core_registration_contract() {
    let root = narwhal_source_tools::pure_gate::project_root();
    let text = fs::read_to_string(root.join("run_tests.sh")).unwrap();
    let block = text
        .split("# UI core source qualification (no deployment).\n")
        .nth(1)
        .unwrap()
        .split("# End UI core source qualification.\n")
        .next()
        .unwrap();
    let gui = text
        .split("    # UI core drivers own both locks; no outer flock.\n")
        .nth(1)
        .unwrap()
        .split("    # End UI core GUI drivers.\n")
        .next()
        .unwrap();

    assert!(block.contains("scripts/source_tools.sh ui-gate --target-dir \"$UI_CORE_TARGET\""));
    assert!(block.contains("scripts/source_tools.sh ui-gate --library \"$UI_CORE_LIBRARY\""));
    assert!(block.contains("export NARWHAL_UI_CORE_LIBRARY=\"$UI_CORE_LIBRARY\""));
    assert!(block.contains("ERROR: required UI-core source/compiler unavailable"));
    assert!(block.contains("exit 2"));
    assert!(!block.contains("scripts/check_ui_core.py"));
    assert!(!block.contains("--stage-dev"));

    assert!(gui.contains("scripts/source_tools.sh ui-gate --library \"$UI_CORE_LIBRARY\""));
    // The Blender-host GUI drivers were deleted with the host; none may return.
    for retired in [
        "spike/test_ui_core_review_gui.py",
        "spike/test_ui_core_popup_gui.py",
        "spike/test_ui_core_popup_failure_gui.py",
        "spike/test_right_dock_rmb_gui.py",
        // The ctypes editor/popup and transcript suites went with the Blender host (gate 51);
        // ui_core's own Rust tests cover that ABI.
        "spike/test_ui_core_editor.py",
        "spike/test_ui_core_popup_failure.py",
        "spike/test_ui_transcript_model.py",
        "spike/test_ui_transcript_consumers.py",
    ] {
        assert!(
            !text.contains(retired),
            "retired Blender GUI driver returned: {retired}"
        );
    }
    assert!(!gui.contains("--legacy"));
    assert!(!gui.contains("flock"));

    assert!(!text.contains("spike/test_ui_transcript_gui.py"));
    assert_eq!(text.matches("scripts/test_release_ui_core.py").count(), 1);
    assert!(!text.contains("scripts/check_ui_core.py"));
    assert!(!text.contains("spike/test_ui_core_gate.py"));
}
