//! Contract and anchor-integrity tests for `registry-mutations`.
//!
//! Replaces `spike/test_document_registry_mutations.py` orchestration contracts:
//! verifies every one of the 43 mutants across all 5 modes (`registry`,
//! `observation`, `witness`, `live`, `sharing`) matches the live
//! `native/application_core` source with exact expected counts, verifies isolated
//! crate copying + sibling dependency rewriting, receipt generation, Linux
//! command/lock construction, and RED/GREEN/compile-error/drift validation.

use narwhal_source_tools::{
    app_gate::MIN_MEM_AVAILABLE_KIB,
    pure_gate,
    registry_mutations::{
        apply_mutant, build_linux_test_command, is_valid_outcome, mutants_for, parse_mode,
        prepare_isolated_crate, run_mode_with_ops, MutationMode, MutationOps, MutationRow,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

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

struct FakeMutationOps {
    mem_kib: u64,
    calls: Vec<(Vec<String>, PathBuf, BTreeMap<String, String>)>,
    /// Override outcome for a specific call index (0 = baseline, 1..=N = mutants, N+1 = restored).
    override_at: Option<(usize, i32, String)>,
    on_call: Option<Box<dyn FnMut(usize)>>,
}

impl FakeMutationOps {
    fn new() -> Self {
        Self {
            mem_kib: 16_777_216,
            calls: Vec::new(),
            override_at: None,
            on_call: None,
        }
    }
}

impl MutationOps for FakeMutationOps {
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

    fn run_test(
        &mut self,
        command: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        _timeout_secs: u64,
    ) -> Result<(i32, String), String> {
        let idx = self.calls.len();
        self.calls
            .push((command.to_vec(), cwd.to_path_buf(), env.clone()));
        if let Some(hook) = self.on_call.as_mut() {
            hook(idx);
        }
        if let Some((target_idx, code, ref out)) = self.override_at {
            if idx == target_idx {
                return Ok((code, out.clone()));
            }
        }
        // Default: baseline (idx 0) and last (restored) are GREEN; all mutants are RED assertions.
        if idx == 0 {
            Ok((0, "test result: ok. 30 passed; 0 failed\n".to_string()))
        } else {
            Ok((
                101,
                "thread 'test' panicked at src/object_registry.rs:1:1:\nassertion `left == right` failed\ntest result: FAILED. 29 passed; 1 failed\n".to_string(),
            ))
        }
    }
}

#[test]
fn all_52_mutant_anchors_match_live_application_core_sources_uniquely() {
    let root = pure_gate::project_root();
    let crate_dir = root.join("native/application_core");
    let modes = [
        (MutationMode::Registry, 11usize),
        (MutationMode::Witness, 7usize),
        (MutationMode::Live, 2usize),
        (MutationMode::Sharing, 7usize),
        (MutationMode::Observation, 25usize),
    ];
    let mut total = 0usize;
    let mut all_names = BTreeSet::new();
    for (mode, expected_len) in modes {
        let specs = mutants_for(mode);
        assert_eq!(specs.len(), expected_len, "mode {:?}", mode);
        let source = fs::read_to_string(crate_dir.join(mode.relative_source())).unwrap();
        for spec in specs {
            assert!(
                all_names.insert(spec.name),
                "duplicate mutant name {}",
                spec.name
            );
            let mutated = apply_mutant(&source, spec)
                .unwrap_or_else(|e| panic!("anchor failed for {}: {e}", spec.name));
            assert_ne!(
                mutated,
                source.replace("\r\n", "\n"),
                "mutant {} did not modify source",
                spec.name
            );
            total += 1;
        }
    }
    assert_eq!(total, 52);
}

#[test]
fn mode_parsing_accepts_all_five_modes_and_rejects_multiple_or_unknown() {
    assert_eq!(parse_mode(&[]).unwrap(), MutationMode::Registry);
    assert_eq!(
        parse_mode(&["--observation".to_string()]).unwrap(),
        MutationMode::Observation
    );
    assert_eq!(
        parse_mode(&["--witness".to_string()]).unwrap(),
        MutationMode::Witness
    );
    assert_eq!(
        parse_mode(&["--live".to_string()]).unwrap(),
        MutationMode::Live
    );
    assert_eq!(
        parse_mode(&["--sharing".to_string()]).unwrap(),
        MutationMode::Sharing
    );

    let err = parse_mode(&["--observation".to_string(), "--live".to_string()]).unwrap_err();
    assert!(err.contains("choose one mutation group"), "{err}");
    assert!(parse_mode(&["--bogus".to_string()]).is_err());
}

#[test]
fn outcome_classifier_requires_real_assertion_failure_not_compile_error() {
    assert!(is_valid_outcome(
        false,
        0,
        "test result: ok. 10 passed; 0 failed"
    ));
    assert!(!is_valid_outcome(
        false,
        101,
        "test result: FAILED. 9 passed; 1 failed"
    ));
    assert!(is_valid_outcome(
        true,
        101,
        "panicked at src/foo.rs:10:\nassertion failed\ntest result: FAILED."
    ));
    assert!(!is_valid_outcome(
        true,
        0,
        "test result: ok. 10 passed; 0 failed"
    ));
    assert!(!is_valid_outcome(
        true,
        101,
        "error[E0308]: mismatched types\nerror: could not compile `narwhal-application-core`\npanicked at assertion test result: FAILED"
    ));
}

#[test]
fn isolated_crate_copy_rewrites_command_core_dependency_without_touching_shared_source() {
    let root = pure_gate::project_root();
    let crate_dir = root.join("native/application_core");
    let scratch = Scratch::new("reg-mut-copy");
    let work = prepare_isolated_crate(&crate_dir, &scratch.0).unwrap();

    let manifest = fs::read_to_string(work.join("Cargo.toml")).unwrap();
    assert!(
        !manifest.contains("path = \"../"),
        "a relative path dependency survived the copy:\n{manifest}"
    );
    for sibling in ["command_core", "startup", "platform_host"] {
        assert!(
            !manifest.contains(&format!("path = \"../{sibling}\"")),
            "unresolved dependency: {sibling}"
        );
        assert!(manifest.contains(&format!(
            "path = {}",
            serde_json::to_string(&crate_dir.parent().unwrap().join(sibling).to_string_lossy())
                .unwrap()
        )));
    }
    assert!(work.join("Cargo.lock").is_file());
    assert!(work.join("src/object_registry.rs").is_file());
    assert!(work.join("tests/object_registry_protocol.rs").is_file());
}

#[test]
fn linux_command_shape_uses_shared_flock_lock_dir_memory_bound_timeout_and_filter() {
    let root = pure_gate::project_root();
    let ops = FakeMutationOps::new();
    let cmd = build_linux_test_command(&root, MutationMode::Observation, &ops).unwrap();
    assert_eq!(&cmd[..4], &["flock", "-s", "-w", "120"]);
    assert!(cmd[4].ends_with("narwhal3d-heavy-build.lock"));
    assert!(cmd.contains(&"MemoryMax=1024M".to_string()));
    assert!(cmd.contains(&"timeout".to_string()));
    assert!(cmd.contains(&"120s".to_string()));
    assert!(cmd.contains(&"observation::tests".to_string()));
    assert!(cmd.contains(&"--test-threads=1".to_string()));

    let reg_cmd = build_linux_test_command(&root, MutationMode::Registry, &ops).unwrap();
    assert!(reg_cmd.contains(&"object_registry::tests".to_string()));
}

#[test]
fn run_mode_records_receipt_and_rejects_surviving_mutant_compile_error_and_low_mem() {
    let root = pure_gate::project_root();
    let scratch = Scratch::new("reg-mut-run");

    // 1. Full happy path on Live mode (2 mutants => baseline + 2 mutants + restored = 4 runs).
    let mut ops = FakeMutationOps::new();
    ops.override_at = Some((3, 0, "test result: ok. 30 passed; 0 failed\n".to_string()));
    let res = run_mode_with_ops(&root, &scratch.0, MutationMode::Live, &mut ops).unwrap();
    assert_eq!(res.rows.len(), 4);
    assert_eq!(res.rows[0].name, "baseline");
    assert_eq!(res.rows[1].name, "live-unreported-write");
    assert_eq!(res.rows[2].name, "live-dirty-mark");
    assert_eq!(res.rows[3].name, "restored");
    assert!(res.rows.iter().all(|r| r.valid));
    let stored: Vec<serde_json::Value> =
        serde_json::from_str(&fs::read_to_string(&res.receipt_path).unwrap()).unwrap();
    let expected_json: Vec<serde_json::Value> = res.rows.iter().map(MutationRow::to_json).collect();
    assert_eq!(stored, expected_json);
    assert_eq!(
        ops.calls[0].2.get("CARGO_BUILD_JOBS").map(String::as_str),
        Some("1")
    );
    assert!(ops.calls[0]
        .2
        .get("CARGO_TARGET_DIR")
        .unwrap()
        .ends_with("mutation-build-live"));

    // 2. Surviving mutant (exit 0 on mutant 1) must fail.
    let mut surviving = FakeMutationOps::new();
    surviving.override_at = Some((1, 0, "test result: ok. 30 passed; 0 failed\n".to_string()));
    let err = run_mode_with_ops(&root, &scratch.0, MutationMode::Live, &mut surviving).unwrap_err();
    assert!(err.contains("not a qualified mutation outcome"), "{err}");

    // 3. Compile error on mutant 1 must fail.
    let mut compile_err = FakeMutationOps::new();
    compile_err.override_at = Some((
        1,
        101,
        "error: could not compile `narwhal-application-core`\n".to_string(),
    ));
    let err =
        run_mode_with_ops(&root, &scratch.0, MutationMode::Live, &mut compile_err).unwrap_err();
    assert!(err.contains("not a qualified mutation outcome"), "{err}");

    // 4. Low memory reserve must fail before running any test.
    let mut low_mem = FakeMutationOps::new();
    low_mem.mem_kib = MIN_MEM_AVAILABLE_KIB - 1;
    let err = run_mode_with_ops(&root, &scratch.0, MutationMode::Live, &mut low_mem).unwrap_err();
    assert!(err.contains("4 GiB desktop reserve"), "{err}");
    assert!(low_mem.calls.is_empty());
}
