//! Application-core build-gate and source/provenance contract tests.
//!
//! Replaces `spike/test_application_core_gate.py` (23 tests) and
//! `spike/test_application_core_source.py` (4 tests).

use narwhal_source_tools::{
    app_gate::{
        self, build_with_ops, default_target_dir, parse_args, parse_mem_available_kib,
        run_gate_with_ops, source_inventory, stage_with_ops, AppGateReceipt, GateOps,
        COMMAND_SESSION_EXPECTED, LIBRARY, MIN_MEM_AVAILABLE_KIB, RUST_TOOLCHAIN,
    },
    audit_entries, config, legacy_scan_bytes, public_files, pure_gate, sha, Entries,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const STEPS: [&str; 8] = [
    "fmt", "clippy", "test", "build", "abi", "history", "io_jobs", "registry",
];
const NEW_BINARY: &[u8] = b"synthetic qualified application core\x00\x01";
const OLD_BINARY: &[u8] = b"previous working application core\x00\x02";

struct Scratch(PathBuf);
impl Scratch {
    fn new(prefix: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "narwhal-{prefix}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
struct RecordedCall {
    step: String,
    command: Vec<String>,
    cwd: PathBuf,
    env: BTreeMap<String, String>,
    timeout_secs: u64,
}

type StepHook = Box<dyn FnMut(&str)>;
type ReplaceHook = Box<dyn FnMut(&Path, &Path) -> Result<(), String>>;

struct FakeGateOps {
    library: PathBuf,
    is_linux: bool,
    mem_kib: u64,
    lock_acquires: usize,
    lock_releases: usize,
    lock_paths: Vec<PathBuf>,
    calls: Vec<RecordedCall>,
    fail_at: Option<String>,
    clippy_warning: bool,
    after_step: Option<StepHook>,
    probe_calls: Vec<(PathBuf, PathBuf)>,
    probe_result: Result<String, String>,
    replace_calls: Vec<(PathBuf, PathBuf)>,
    replace_hook: Option<ReplaceHook>,
}

impl FakeGateOps {
    fn new(library: PathBuf) -> Self {
        Self {
            library,
            is_linux: true,
            mem_kib: 16_777_216,
            lock_acquires: 0,
            lock_releases: 0,
            lock_paths: Vec::new(),
            calls: Vec::new(),
            fail_at: None,
            clippy_warning: false,
            after_step: None,
            probe_calls: Vec::new(),
            probe_result: Ok(COMMAND_SESSION_EXPECTED.to_string()),
            replace_calls: Vec::new(),
            replace_hook: None,
        }
    }

    fn step_names(&self) -> Vec<String> {
        self.calls.iter().map(|c| c.step.clone()).collect()
    }
}

impl GateOps for FakeGateOps {
    fn is_linux(&self) -> bool {
        self.is_linux
    }

    fn mem_available_kib(&self) -> Result<u64, String> {
        Ok(self.mem_kib)
    }

    fn memory_bound_prefix(&self, _root: &Path, memory_max: &str) -> Result<Vec<String>, String> {
        Ok(vec![
            "systemd-run".to_string(),
            "--user".to_string(),
            "--scope".to_string(),
            "--quiet".to_string(),
            "-p".to_string(),
            format!("MemoryMax={memory_max}"),
            "-p".to_string(),
            "MemorySwapMax=0".to_string(),
            "--".to_string(),
        ])
    }

    fn acquire_heavy_lock(&mut self, lock_path: &Path) -> Result<(), String> {
        self.lock_acquires += 1;
        self.lock_paths.push(lock_path.to_path_buf());
        Ok(())
    }

    fn release_heavy_lock(&mut self) {
        self.lock_releases += 1;
    }

    fn run_command(
        &mut self,
        command: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
    ) -> Result<(), String> {
        let step = if let Some(idx) = command.iter().position(|a| a == "cargo") {
            command
                .get(idx + 2)
                .cloned()
                .unwrap_or_else(|| "unknown-cargo".to_string())
        } else if command
            .iter()
            .any(|a| a.ends_with("test_document_session_abi.py"))
        {
            "abi".to_string()
        } else if command
            .iter()
            .any(|a| a.ends_with("test_rust_history_abi.py"))
        {
            "history".to_string()
        } else if command
            .iter()
            .any(|a| a.ends_with("test_native_load_jobs.py"))
        {
            "io_jobs".to_string()
        } else if command
            .iter()
            .any(|a| a.ends_with("test_document_registry_abi.py"))
        {
            "registry".to_string()
        } else {
            panic!("unexpected subprocess: {command:?}");
        };

        self.calls.push(RecordedCall {
            step: step.clone(),
            command: command.to_vec(),
            cwd: cwd.to_path_buf(),
            env: env.clone(),
            timeout_secs,
        });

        let strict_warning = step == "clippy"
            && self.clippy_warning
            && command.ends_with(&["--".to_string(), "-D".to_string(), "warnings".to_string()]);
        if self.fail_at.as_deref() == Some(step.as_str()) || strict_warning {
            return Err(format!(
                "command exited with status 23: {}",
                command.join(" ")
            ));
        }
        if step == "build" {
            if let Some(parent) = self.library.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&self.library, NEW_BINARY).unwrap();
        }
        if let Some(hook) = self.after_step.as_mut() {
            hook(&step);
        }
        Ok(())
    }

    fn probe_command_session(&mut self, library: &Path, root: &Path) -> Result<String, String> {
        self.probe_calls
            .push((library.to_path_buf(), root.to_path_buf()));
        self.probe_result.clone()
    }

    fn atomic_replace(&mut self, source: &Path, destination: &Path) -> Result<(), String> {
        self.replace_calls
            .push((source.to_path_buf(), destination.to_path_buf()));
        if let Some(hook) = self.replace_hook.as_mut() {
            hook(source, destination)
        } else {
            fs::rename(source, destination).map_err(|e| e.to_string())
        }
    }
}

struct Sandbox {
    _scratch: Scratch,
    root: PathBuf,
    crate_dir: PathBuf,
    src_file: PathBuf,
    target: PathBuf,
    library: PathBuf,
    destination: PathBuf,
    receipt_path: PathBuf,
    ops: FakeGateOps,
}

impl Sandbox {
    fn new() -> Self {
        let scratch = Scratch::new("app-gate");
        let base = app_gate::resolve_path(&scratch.0).unwrap();
        let root = base.join("checkout");
        let crate_dir = root.join("native/application_core");
        let src_file = crate_dir.join("src/lib.rs");
        fs::create_dir_all(src_file.parent().unwrap()).unwrap();
        fs::write(&src_file, "pub fn fixture() {}\n").unwrap();
        fs::write(crate_dir.join("Cargo.toml"), "synthetic manifest\n").unwrap();
        fs::write(crate_dir.join("Cargo.lock"), "synthetic lockfile\n").unwrap();
        let target = base.join("target");
        let library = target.join("release").join(LIBRARY);
        let destination = root
            .join("artifacts/application-core/linux-x86_64")
            .join(LIBRARY);
        let receipt_path = destination.parent().unwrap().join("build.json");
        let ops = FakeGateOps::new(library.clone());
        Self {
            _scratch: scratch,
            root,
            crate_dir,
            src_file,
            target,
            library,
            destination,
            receipt_path,
            ops,
        }
    }

    fn seed_prior_binary(&self) {
        fs::create_dir_all(self.destination.parent().unwrap()).unwrap();
        fs::write(&self.destination, OLD_BINARY).unwrap();
        fs::write(&self.receipt_path, "{\"previous\": true}\n").unwrap();
    }

    fn assert_prior_untouched(&self) {
        assert_eq!(fs::read(&self.destination).unwrap(), OLD_BINARY);
        assert_eq!(
            fs::read_to_string(&self.receipt_path).unwrap(),
            "{\"previous\": true}\n"
        );
    }

    fn backup_path(&self) -> PathBuf {
        self.root
            .join("artifacts/application-core/backups")
            .join(sha(OLD_BINARY))
            .join(LIBRARY)
    }
}

#[test]
fn required_order_flags_environment_and_receipt() {
    let mut box_ = Sandbox::new();
    let expected_sources = source_inventory(&box_.root).unwrap();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();

    assert_eq!(box_.ops.step_names(), STEPS);
    assert_eq!(box_.ops.lock_acquires, 1);
    assert_eq!(box_.ops.lock_releases, 1);
    assert!(box_.ops.lock_paths[0].ends_with("narwhal3d-heavy-build.lock"));

    for call in &box_.ops.calls {
        assert!(call.timeout_secs > 0, "step {} timeout", call.step);
        assert_eq!(call.cwd, box_.root, "step {} cwd", call.step);
        match call.step.as_str() {
            "io_jobs" => {
                assert_eq!(
                    &call.command[call.command.len() - 2..],
                    &[
                        "-B".to_string(),
                        box_.root
                            .join("spike/test_native_load_jobs.py")
                            .to_string_lossy()
                            .into_owned()
                    ]
                );
                assert_eq!(
                    call.env.get("NARWHAL_APPLICATION_CORE").map(String::as_str),
                    Some(box_.library.to_string_lossy().as_ref())
                );
            }
            "registry" => {
                assert_eq!(
                    &call.command[call.command.len() - 5..],
                    &[
                        "-B".to_string(),
                        box_.root
                            .join("spike/test_document_registry_abi.py")
                            .to_string_lossy()
                            .into_owned(),
                        "--library".to_string(),
                        box_.library.to_string_lossy().into_owned(),
                        "--mutations".to_string(),
                    ]
                );
                assert_eq!(
                    call.env.get("NARWHAL_APPLICATION_CORE").map(String::as_str),
                    Some(box_.library.to_string_lossy().as_ref())
                );
            }
            "abi" | "history" => {
                let (file, flag) = if call.step == "abi" {
                    ("test_document_session_abi.py", "--mutation")
                } else {
                    ("test_rust_history_abi.py", "--mutations")
                };
                assert_eq!(
                    &call.command[call.command.len() - 3..],
                    &[
                        "-B".to_string(),
                        box_.root
                            .join("spike")
                            .join(file)
                            .to_string_lossy()
                            .into_owned(),
                        flag.to_string(),
                    ]
                );
                assert_eq!(
                    call.env.get("NARWHAL_HISTORY_CORE").map(String::as_str),
                    Some(box_.library.to_string_lossy().as_ref())
                );
                assert_eq!(
                    call.env.get("NARWHAL_APPLICATION_CORE").map(String::as_str),
                    Some(box_.library.to_string_lossy().as_ref())
                );
                assert_eq!(
                    call.env.get("PYTHONDONTWRITEBYTECODE").map(String::as_str),
                    Some("1")
                );
            }
            _ => {
                let cargo_idx = call.command.iter().position(|a| a == "cargo").unwrap();
                assert_eq!(call.command[cargo_idx + 1], RUST_TOOLCHAIN);
                let manifest_idx = call
                    .command
                    .iter()
                    .position(|a| a == "--manifest-path")
                    .unwrap();
                assert_eq!(
                    call.command[manifest_idx + 1],
                    box_.crate_dir.join("Cargo.toml").to_string_lossy()
                );
                assert_eq!(
                    call.env.get("CARGO_BUILD_JOBS").map(String::as_str),
                    Some("1")
                );
                assert_eq!(
                    call.env.get("CARGO_INCREMENTAL").map(String::as_str),
                    Some("0")
                );
                if call.step == "fmt" {
                    assert!(call.command.contains(&"--check".to_string()));
                } else {
                    assert!(call.command.contains(&"--locked".to_string()));
                    assert!(call.command.contains(&"--offline".to_string()));
                    let target_idx = call
                        .command
                        .iter()
                        .position(|a| a == "--target-dir")
                        .unwrap();
                    assert_eq!(call.command[target_idx + 1], box_.target.to_string_lossy());
                }
                if call.step == "clippy" {
                    assert!(call.command.contains(&"--all-targets".to_string()));
                    assert_eq!(
                        &call.command[call.command.len() - 3..],
                        &["--".to_string(), "-D".to_string(), "warnings".to_string()]
                    );
                }
                if call.step == "test" || call.step == "build" {
                    assert!(call.command.contains(&"--release".to_string()));
                }
            }
        }
    }

    assert_eq!(library, box_.library);
    assert_eq!(receipt.source_inputs, expected_sources);
    assert_eq!(receipt.library_sha256, sha(NEW_BINARY));
    assert_eq!(receipt.abi, 1);
    assert_eq!(receipt.history_abi, 1);
    assert_eq!(receipt.object_registry_abi, 1);
    assert_eq!(receipt.load_jobs_abi, 1);
    assert_eq!(receipt.save_jobs_abi, 2);
    assert!(!box_.destination.exists());
}

#[test]
fn staging_requires_all_abi_qualifications() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    box_.seed_prior_binary();

    let mut bad = receipt.clone();
    bad.object_registry_abi = 0;
    let err = stage_with_ops(&box_.root, &library, &bad, &mut box_.ops).unwrap_err();
    assert!(err.contains("object registry"), "{err}");
    box_.assert_prior_untouched();

    for mut variant in [
        AppGateReceipt {
            abi: 0,
            ..receipt.clone()
        },
        AppGateReceipt {
            history_abi: 0,
            ..receipt.clone()
        },
        AppGateReceipt {
            load_jobs_abi: 0,
            ..receipt.clone()
        },
        AppGateReceipt {
            save_jobs_abi: 0,
            ..receipt
        },
    ] {
        let err = stage_with_ops(&box_.root, &library, &variant, &mut box_.ops).unwrap_err();
        assert!(err.contains("qualified before staging"), "{err}");
        variant.abi = 1;
        box_.assert_prior_untouched();
    }
}

#[test]
fn run_gate_only_stages_when_requested_and_after_all_checks() {
    let mut box_ = Sandbox::new();
    run_gate_with_ops(&box_.root, &box_.target, false, &mut box_.ops).unwrap();
    assert_eq!(box_.ops.step_names(), STEPS);
    assert!(!box_.destination.exists());
    assert!(box_.ops.probe_calls.is_empty());

    let mut box2 = Sandbox::new();
    run_gate_with_ops(&box2.root, &box2.target, true, &mut box2.ops).unwrap();
    assert_eq!(box2.ops.step_names(), STEPS);
    assert_eq!(box2.ops.probe_calls.len(), 1);
    assert_eq!(fs::read(&box2.destination).unwrap(), NEW_BINARY);
}

#[test]
fn each_failed_check_aborts_before_staging() {
    for (index, step) in STEPS.iter().enumerate() {
        let mut box_ = Sandbox::new();
        box_.seed_prior_binary();
        box_.ops.fail_at = Some((*step).to_string());
        let err = run_gate_with_ops(&box_.root, &box_.target, true, &mut box_.ops).unwrap_err();
        assert!(err.contains("23"), "step {step}: {err}");
        assert_eq!(box_.ops.step_names(), &STEPS[..=index]);
        assert!(box_.ops.probe_calls.is_empty());
        box_.assert_prior_untouched();
    }
}

#[test]
fn clippy_warning_is_fatal() {
    let mut box_ = Sandbox::new();
    box_.ops.clippy_warning = true;
    let err = run_gate_with_ops(&box_.root, &box_.target, true, &mut box_.ops).unwrap_err();
    assert!(err.contains("23"), "{err}");
    assert_eq!(box_.ops.step_names(), ["fmt", "clippy"]);
    assert!(!box_.destination.exists());
}

#[test]
fn source_edit_during_qualification_aborts_before_stage() {
    let mut box_ = Sandbox::new();
    box_.seed_prior_binary();
    let src = box_.src_file.clone();
    box_.ops.after_step = Some(Box::new(move |step| {
        if step == "abi" {
            fs::write(&src, "pub fn altered() {}\n").unwrap();
        }
    }));
    let err = run_gate_with_ops(&box_.root, &box_.target, true, &mut box_.ops).unwrap_err();
    assert!(err.contains("sources changed"), "{err}");
    assert_eq!(box_.ops.step_names(), STEPS);
    assert!(box_.ops.probe_calls.is_empty());
    box_.assert_prior_untouched();
}

#[test]
fn source_inventory_detects_edits_additions_and_deletions() {
    let box_ = Sandbox::new();
    let before = source_inventory(&box_.root).unwrap();
    let key = "native/application_core/src/lib.rs";
    assert_eq!(before[key], sha(&fs::read(&box_.src_file).unwrap()));

    fs::write(&box_.src_file, "pub fn altered() {}\n").unwrap();
    assert_ne!(before[key], source_inventory(&box_.root).unwrap()[key]);

    let extra = box_.crate_dir.join("build.rs");
    fs::write(&extra, "fn main() {}\n").unwrap();
    assert!(source_inventory(&box_.root)
        .unwrap()
        .contains_key("native/application_core/build.rs"));

    fs::remove_file(&box_.src_file).unwrap();
    assert!(!source_inventory(&box_.root).unwrap().contains_key(key));
}

#[test]
fn in_project_targets_refused_before_tools_or_lock() {
    let mut box_ = Sandbox::new();
    let mut candidates = vec![box_.root.clone(), box_.root.join("target")];
    let alias = box_.target.parent().unwrap().join("source-alias");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&box_.root, &alias).unwrap();
        candidates.push(alias.join("target"));
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(&box_.root, &alias).is_ok() {
            candidates.push(alias.join("target"));
        }
    }
    for target in candidates {
        let err = build_with_ops(&box_.root, &target, &mut box_.ops).unwrap_err();
        assert!(err.contains("outside the source checkout"), "{err}");
    }
    assert!(box_.ops.calls.is_empty());
    assert_eq!(box_.ops.lock_acquires, 0);
    assert!(!box_.root.join("target").exists());
}

#[test]
fn staging_refuses_changed_source() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    box_.seed_prior_binary();
    fs::write(&box_.src_file, "pub fn altered() {}\n").unwrap();
    let err = stage_with_ops(&box_.root, &library, &receipt, &mut box_.ops).unwrap_err();
    assert!(err.contains("qualified inputs changed"), "{err}");
    box_.assert_prior_untouched();
}

#[test]
fn staging_refuses_changed_binary() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    box_.seed_prior_binary();
    fs::write(&library, b"unqualified replacement").unwrap();
    let err = stage_with_ops(&box_.root, &library, &receipt, &mut box_.ops).unwrap_err();
    assert!(err.contains("qualified inputs changed"), "{err}");
    box_.assert_prior_untouched();
}

#[test]
fn staging_refuses_library_failing_command_session_probe() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    box_.seed_prior_binary();
    box_.ops.probe_result = Err("command-session admission failed: no nc_* exports".to_string());
    let err = stage_with_ops(&box_.root, &library, &receipt, &mut box_.ops).unwrap_err();
    assert!(err.contains("command-session admission failed"), "{err}");
    box_.assert_prior_untouched();
    let entries: BTreeSet<PathBuf> = fs::read_dir(box_.destination.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(
        entries,
        BTreeSet::from([box_.destination.clone(), box_.receipt_path.clone()])
    );
}

#[test]
fn staging_backs_up_previous_binary_and_atomically_replaces() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    box_.seed_prior_binary();

    let expected_dest = box_.destination.clone();
    let expected_receipt_path = box_.receipt_path.clone();
    let expected_backup = box_.backup_path();
    let lib_clone = library.clone();

    box_.ops.replace_hook = Some(Box::new(move |source, destination| {
        assert_eq!(destination, expected_dest);
        assert_eq!(source.parent(), destination.parent());
        assert_ne!(source, lib_clone);
        assert_eq!(fs::read(source).unwrap(), NEW_BINARY);
        assert_eq!(fs::read(destination).unwrap(), OLD_BINARY);
        assert_eq!(
            fs::read_to_string(&expected_receipt_path).unwrap(),
            "{\"previous\": true}\n"
        );
        assert_eq!(fs::read(&expected_backup).unwrap(), OLD_BINARY);
        fs::rename(source, destination).map_err(|e| e.to_string())
    }));

    stage_with_ops(&box_.root, &library, &receipt, &mut box_.ops).unwrap();
    assert_eq!(box_.ops.replace_calls.len(), 1);
    assert_eq!(box_.ops.probe_calls, vec![(library, box_.root.clone())]);
    assert_eq!(fs::read(&box_.destination).unwrap(), NEW_BINARY);
    let stored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&box_.receipt_path).unwrap()).unwrap();
    assert_eq!(stored, receipt.to_json());
    assert_eq!(fs::read(box_.backup_path()).unwrap(), OLD_BINARY);
    let entries: BTreeSet<PathBuf> = fs::read_dir(box_.destination.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(
        entries,
        BTreeSet::from([box_.destination.clone(), box_.receipt_path.clone()])
    );
}

#[test]
fn failed_atomic_replace_preserves_previous_and_cleans_temporary() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    box_.seed_prior_binary();
    box_.ops.replace_hook = Some(Box::new(|_, _| Err("replace denied".to_string())));

    let err = stage_with_ops(&box_.root, &library, &receipt, &mut box_.ops).unwrap_err();
    assert!(err.contains("replace denied"), "{err}");
    box_.assert_prior_untouched();
    assert_eq!(fs::read(box_.backup_path()).unwrap(), OLD_BINARY);
    let entries: BTreeSet<PathBuf> = fs::read_dir(box_.destination.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(
        entries,
        BTreeSet::from([box_.destination.clone(), box_.receipt_path.clone()])
    );
}

#[test]
fn staging_refuses_corrupted_existing_backup() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    box_.seed_prior_binary();
    let backup = box_.backup_path();
    fs::create_dir_all(backup.parent().unwrap()).unwrap();
    fs::write(&backup, b"wrong backup").unwrap();

    let err = stage_with_ops(&box_.root, &library, &receipt, &mut box_.ops).unwrap_err();
    assert!(err.contains("backup mismatch"), "{err}");
    box_.assert_prior_untouched();
    assert_eq!(fs::read(&backup).unwrap(), b"wrong backup");
}

#[test]
fn staging_refuses_symlink_destination_even_if_dangling() {
    let mut box_ = Sandbox::new();
    let (library, receipt) = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap();
    fs::create_dir_all(box_.destination.parent().unwrap()).unwrap();
    let victim = box_.target.parent().unwrap().join("unrelated-binary");

    for existing in [true, false] {
        if existing {
            fs::write(&victim, OLD_BINARY).unwrap();
        } else {
            let _ = fs::remove_file(&victim);
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&victim, &box_.destination).unwrap();
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(&victim, &box_.destination).is_err() {
                // Unprivileged Windows without Developer Mode cannot create file symlinks.
                return;
            }
        }
        let err = stage_with_ops(&box_.root, &library, &receipt, &mut box_.ops).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(fs::symlink_metadata(&box_.destination)
            .unwrap()
            .file_type()
            .is_symlink());
        if existing {
            assert_eq!(fs::read(&victim).unwrap(), OLD_BINARY);
        } else {
            assert!(!victim.exists());
        }
        assert!(!box_.receipt_path.exists());
        fs::remove_file(&box_.destination).unwrap();
    }
}

#[test]
fn refuses_non_linux_and_low_memory() {
    let mut box_ = Sandbox::new();
    box_.ops.is_linux = false;
    let err = build_with_ops(&box_.root, &box_.target, &mut box_.ops).unwrap_err();
    assert!(err.contains("platform native builder"), "{err}");
    assert_eq!(box_.ops.lock_acquires, 0);

    let mut box2 = Sandbox::new();
    box2.ops.mem_kib = MIN_MEM_AVAILABLE_KIB - 1;
    let err = build_with_ops(&box2.root, &box2.target, &mut box2.ops).unwrap_err();
    assert!(err.contains("4 GiB desktop reserve"), "{err}");
    assert_eq!(box2.ops.lock_acquires, 1);
    assert_eq!(box2.ops.lock_releases, 1);
    assert!(box2.ops.calls.is_empty());

    assert_eq!(
        parse_mem_available_kib("MemTotal: 32000000 kB\nMemAvailable: 16777216 kB\n").unwrap(),
        16_777_216
    );
    assert!(parse_mem_available_kib("MemTotal: 32000000 kB\n").is_err());
}

#[test]
fn cli_parsing_and_default_target_dir_contract() {
    let root = PathBuf::from("/fake/root");
    let parsed = parse_args(
        &[
            "--target-dir".to_string(),
            "/tmp/out".to_string(),
            "--stage-dev".to_string(),
        ],
        root.clone(),
    )
    .unwrap();
    assert_eq!(parsed.root, root);
    assert_eq!(parsed.target_dir, Some(PathBuf::from("/tmp/out")));
    assert!(parsed.stage_dev);
    assert!(!parsed.print_default_target_dir);

    assert!(parse_args(&["--unknown-flag".to_string()], root.clone()).is_err());
    assert!(parse_args(&["--target-dir".to_string()], root).is_err());

    let default_dir = default_target_dir();
    assert!(default_dir.ends_with(Path::new("narwhal3d-application-core").join("target")));
}

// ---- Source & provenance contracts (replaces spike/test_application_core_source.py) ----

#[test]
fn native_crate_and_host_closure_in_public_manifest() {
    let root = pure_gate::project_root();
    let cfg = config();
    let manifest: BTreeSet<String> = public_files(&root, &cfg).unwrap().into_iter().collect();

    fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            if path.is_dir() {
                walk_files(root, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(rel);
            }
        }
    }

    let mut crate_files = Vec::new();
    walk_files(
        &root,
        &root.join("native/application_core"),
        &mut crate_files,
    );
    assert!(!crate_files.is_empty());
    for rel in crate_files {
        assert!(
            manifest.contains(&rel),
            "missing from public manifest: {rel}"
        );
    }
    for required in [
        "narwhal3d/document_metadata.py",
        "narwhal3d/native_document_session.py",
        "native/source_tools/src/app_gate.rs",
        "native/source_tools/src/registry_mutations.rs",
        "native/source_tools/tests/app_gate.rs",
        "native/source_tools/tests/registry_mutations.rs",
        "scripts/test_release_application_core.py",
        "spike/test_document_session_abi.py",
        "spike/test_document_session_integration.py",
    ] {
        assert!(
            manifest.contains(required),
            "missing required closure path: {required}"
        );
    }
}

fn has_legacy_word(blob: &[u8]) -> bool {
    let needle = concat!("rhi", "no").as_bytes();
    let mut start = 0;
    while start + needle.len() <= blob.len() {
        let Some(pos) = blob[start..]
            .windows(needle.len())
            .position(|w| w == needle)
        else {
            return false;
        };
        let at = start + pos;
        let boundary = at == 0 || !(blob[at - 1].is_ascii_alphanumeric() || blob[at - 1] == b'_');
        if boundary && !blob[at + needle.len()..].starts_with(b"3dm") {
            return true;
        }
        start = at + 1;
    }
    false
}

fn check_attribution_with<F>(root: &Path, filter: F) -> Result<(), String>
where
    F: Fn(&str, &[u8]) -> Vec<u8>,
{
    let paths = [
        "native/application_core/src/ordinal_map.rs",
        "native/application_core/generate_ordinal.rs",
        "native/application_core/OPENNURBS_LICENSE",
    ];
    let private = concat!("\nRhi", "no private implementation notes\n").as_bytes();
    for path in paths {
        let data = fs::read(root.join(path)).map_err(|e| e.to_string())?;
        if has_legacy_word(&filter(path, &data)) {
            return Err(format!("legitimate attribution rejected for {path}"));
        }
        let mut with_private = data.clone();
        with_private.extend_from_slice(private);
        if !has_legacy_word(&filter(path, &with_private)) {
            return Err(format!("private text not detected in {path}"));
        }
        if !has_legacy_word(&filter("notes.txt", &data)) {
            return Err(format!("blanket exemption leaked to notes.txt for {path}"));
        }
        let lower: Vec<u8> = data.iter().map(u8::to_ascii_lowercase).collect();
        if !lower
            .windows(b"registered trademark".len())
            .any(|w| w == b"registered trademark")
        {
            return Err(format!("missing registered trademark text in {path}"));
        }
    }
    Ok(())
}

#[test]
fn exact_legal_attribution_not_blanket_file_exemption_and_mutations_go_red() {
    let root = pure_gate::project_root();
    check_attribution_with(&root, legacy_scan_bytes).unwrap();

    // Mutating the attribution filter to either never filter (lowercase only) or
    // blanket-strip everything (empty bytes) must both go RED.
    assert!(check_attribution_with(&root, |_, blob| {
        blob.iter().map(u8::to_ascii_lowercase).collect()
    })
    .is_err());
    assert!(check_attribution_with(&root, |_, _| Vec::new()).is_err());
}

#[test]
fn other_private_markers_still_rejected_in_licensed_source() {
    let root = pure_gate::project_root();
    let cfg = config();
    let path = "native/application_core/src/ordinal_map.rs";
    let data = fs::read(root.join(path)).unwrap();
    for extra in [
        concat!("// Owner", ": private\n").as_bytes(),
        concat!("// gh", "p_secret\n").as_bytes(),
    ] {
        let mut blob = data.clone();
        blob.extend_from_slice(extra);
        let mut entries: Entries = BTreeMap::new();
        entries.insert(path.to_string(), ("100644".to_string(), blob));
        let problems = audit_entries(&root, &entries, false, &cfg);
        assert!(
            !problems.is_empty(),
            "private marker survived audit in {path}"
        );
    }
}

#[test]
fn startup_dependency_inputs_are_hashed_and_drift_is_refused() {
    let mut sandbox = Sandbox::new();
    let startup = sandbox.root.join("native/startup/src/lib.rs");
    fs::create_dir_all(startup.parent().unwrap()).unwrap();
    fs::write(&startup, "pub const STARTUP: u32 = 1;\n").unwrap();
    let inventory = source_inventory(&sandbox.root).unwrap();
    assert_eq!(
        inventory.get("native/startup/src/lib.rs"),
        Some(&sha(&fs::read(&startup).unwrap()))
    );
    let (library, receipt) =
        build_with_ops(&sandbox.root, &sandbox.target, &mut sandbox.ops).unwrap();
    fs::write(&startup, "pub const STARTUP: u32 = 2;\n").unwrap();
    assert!(stage_with_ops(&sandbox.root, &library, &receipt, &mut sandbox.ops).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn real_available_memory_is_reported_in_kib() {
    use narwhal_source_tools::app_gate::RealGateOps;
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap();
    let direct = parse_mem_available_kib(&meminfo).unwrap();
    let real = RealGateOps::default().mem_available_kib().unwrap();
    // Free memory moves between the two reads; a unit error is 1024x off.
    assert!(
        real > direct / 2 && real < direct * 2,
        "real {real} vs {direct}"
    );
}
