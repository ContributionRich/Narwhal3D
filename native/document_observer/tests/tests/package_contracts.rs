//! Packaging admission contract tests; fixture bytes are not native runtime qualification.
//! Replaces `spike/test_document_observer_package.py` with equivalent Rust coverage.

use compact_observer_check::staging::{
    self, COMPACT_RESOURCE_CONTRACT, HOST_LINUX_X86_64, HOST_WINDOWS_X86_64, SDIST_SHA256,
    SNAPSHOT_HOST_LINUX_X86_64,
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

struct TempFixture {
    root: PathBuf,
    source: PathBuf,
    native: PathBuf,
    app: PathBuf,
    library: PathBuf,
    receipt: PathBuf,
    record: Value,
}

impl Drop for TempFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl TempFixture {
    fn new() -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "observer-package-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source");
        let native = root.join("native");
        let app = root.join("app");
        let mut fields = BTreeMap::new();
        for (key, name) in [
            ("source_sha256", "native/document_observer/observer.cpp"),
            ("adapter_sha256", "narwhal3d/native_object_registry.py"),
            ("loader_sha256", "narwhal3d/native_document_observer.py"),
        ] {
            let path = source.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, name).unwrap();
            fields.insert(key, staging::sha256_file(&path).unwrap());
        }
        let directory = native.join("document-observer");
        fs::create_dir_all(&directory).unwrap();
        let library = directory.join("_narwhal_document_observer.so");
        fs::write(&library, b"packaging fixture; NOT a native library").unwrap();
        fs::write(
            directory.join("libnarwhal_document_observer.so"),
            b"native ABI fixture",
        )
        .unwrap();
        let core = native.join("libnarwhal_application_core.so");
        fs::write(&core, b"core packaging fixture").unwrap();
        let receipt = directory.join("build.json");
        let native_sources: Map<String, Value> =
            narwhal_source_tools::windows_assemble::OBSERVER_ABI_SOURCES
                .iter()
                .map(|rel| {
                    let path = source.join(rel);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(&path, format!("ABI fixture: {rel}")).unwrap();
                    (rel.to_string(), json!(staging::sha256_file(&path).unwrap()))
                })
                .collect();
        let record = json!({

            "upstream_sdist_sha256": SDIST_SHA256,
            "source_sha256": fields["source_sha256"],
            "native_sources": native_sources,
            "host": {
                "version": "8.35.0",
                "sha256": HOST_LINUX_X86_64,
                "cache_tag": "cpython-313",
                "soabi": "cpython-313-x86_64-linux-gnu",
                "extension": "/private/path"
            },
            "entries": [{
                "label": "control",
                "status": "GREEN",
                "sha256": staging::sha256_file(&library).unwrap(),
                "native_abi_sha256": staging::sha256_file(&directory.join("libnarwhal_document_observer.so")).unwrap(),
                "library": "/private/build/path"
            }],
            "integration": {
                "loader": {"status": "GREEN"},
                "registry": {"status": "GREEN"},
                "core_sha256": staging::sha256_file(&core).unwrap(),
                "adapter_sha256": fields["adapter_sha256"],
                "loader_sha256": fields["loader_sha256"]
            }
        });
        let fx = Self {
            root,
            source,
            native,
            app,
            library,
            receipt,
            record,
        };
        fx.save();
        fx
    }

    fn save(&self) {
        fs::write(&self.receipt, serde_json::to_string(&self.record).unwrap()).unwrap();
    }

    fn compact_proof(&self) -> Value {
        let paths = [
            "native/document_observer/observer.cpp",
            "native/document_observer/Cargo.toml",
            "native/document_observer/Cargo.lock",
            "native/document_observer/build.rs",
            "native/document_observer/native_sdk.cpp",
            "native/document_observer/observer_abi.h",
            "native/document_observer/src/lib.rs",
            "native/application_core/Cargo.toml",
            "native/application_core/Cargo.lock",
            "native/command_core/Cargo.toml",
            "native/pure_core/Cargo.toml",
            "native/application_core/include/narwhal_application_core.h",
            "narwhal3d/native_document_observer.py",
            "narwhal3d/native_object_registry.py",
            "narwhal3d/document_object_registry.py",
            "narwhal3d/model.py",
            "narwhal3d/native_document_session.py",
            "native/application_core/src/lib.rs",
            "native/command_core/src/lib.rs",
            "native/pure_core/src/lib.rs",
        ];
        let mut sources = Map::new();
        for name in paths {
            let path = self.source.join(name);
            if !path.exists() {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, format!("packaging-only fixture: {name}")).unwrap();
            }
            sources.insert(
                name.to_string(),
                Value::String(staging::sha256_file(&path).unwrap()),
            );
        }
        json!({
            "version": 1,
            "resource_contract": COMPACT_RESOURCE_CONTRACT,
            "observer_sha256": staging::sha256_file(&self.library).unwrap(),
            "native_abi_sha256": self.record["entries"][0]["native_abi_sha256"],
            "core_sha256": staging::sha256_file(&self.native.join("libnarwhal_application_core.so")).unwrap(),
            "sources": Value::Object(sources)
        })
    }

    fn lifetime_proof(&self) -> Value {
        json!({
            "abi": 1,
            "platform": "linux-x86_64",
            "library_sha256": staging::sha256_file(&self.library).unwrap(),
            "native_abi_sha256": self.record["entries"][0]["native_abi_sha256"],
            "host_sha256": HOST_LINUX_X86_64,
            "source_sha256": self.record["source_sha256"],
            "loader_sha256": self.record["integration"]["loader_sha256"],
            "checks": staging::lifetime_checks_json()
        })
    }

    fn windows_pair(&self) -> (PathBuf, PathBuf) {
        let directory = self.root.join("windows-observer");
        fs::create_dir_all(&directory).unwrap();
        let library = directory.join("_narwhal_document_observer.pyd");
        fs::write(&library, b"windows packaging fixture; NOT a native library").unwrap();
        let core = self.root.join("runtime/narwhal_application_core.dll");
        fs::create_dir_all(core.parent().unwrap()).unwrap();
        fs::write(&core, b"windows core packaging fixture").unwrap();
        let record = json!({
            "upstream_sdist_sha256": SDIST_SHA256,
            "source_sha256": self.record["source_sha256"],
            "host": {
                "version": "8.35.0",
                "sha256": HOST_WINDOWS_X86_64,
                "cache_tag": "cpython-313",
                "soabi": "cp313-win_amd64",
                "extension": "C:/private/path"
            },
            "entries": [{
                "label": "control",
                "status": "GREEN",
                "sha256": staging::sha256_file(&library).unwrap(),
                "library": "C:/private/build"
            }],
            "integration": {
                "loader": {"status": "GREEN"},
                "registry": {"status": "GREEN"},
                "core_sha256": staging::sha256_file(&core).unwrap(),
                "adapter_sha256": self.record["integration"]["adapter_sha256"],
                "loader_sha256": self.record["integration"]["loader_sha256"]
            }
        });
        fs::write(
            directory.join("build.json"),
            serde_json::to_string(&record).unwrap(),
        )
        .unwrap();
        (directory, core)
    }
}

#[test]
fn pair_is_copied_without_private_build_paths() {
    let fx = TempFixture::new();
    staging::stage(
        &fx.source,
        &fx.native,
        &fx.app,
        "linux-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap();
    let dest = fx.app.join("narwhal3d/native/document-observer");
    assert_eq!(
        fs::read(dest.join("_narwhal_document_observer.so")).unwrap(),
        fs::read(&fx.library).unwrap()
    );
    assert!(
        dest.join("libnarwhal_document_observer.so").is_file(),
        "native ABI must ship beside shim"
    );
    assert_eq!(
        fs::read(dest.join("libnarwhal_document_observer.so")).unwrap(),
        fs::read(fx.library.with_file_name("libnarwhal_document_observer.so")).unwrap()
    );
    let receipt_text = fs::read_to_string(dest.join("build.json")).unwrap();

    let staged: Value = serde_json::from_str(&receipt_text).unwrap();
    assert_eq!(staged["native_sources"], fx.record["native_sources"]);
    assert_eq!(
        staged["entries"][0]["native_abi_sha256"],
        fx.record["entries"][0]["native_abi_sha256"]
    );
    assert!(!receipt_text.contains("/private/"));
    let err = staging::stage(
        &fx.source,
        &fx.native,
        &fx.app,
        "linux-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap_err();
    assert!(err.contains("already exists"), "{err}");
}

#[test]
fn compact_proof_is_preserved_but_never_implicitly_activated() {
    let mut fx = TempFixture::new();
    let proof = fx.compact_proof();
    fx.record["compact"] = proof.clone();
    fx.save();
    staging::stage(
        &fx.source,
        &fx.native,
        &fx.app,
        "linux-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap();
    let shipped: Value = serde_json::from_str(
        &fs::read_to_string(fx.app.join("narwhal3d/native/document-observer/build.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(shipped.get("compact"), Some(&proof));
    assert_eq!(
        shipped["compact"]["resource_contract"],
        json!(COMPACT_RESOURCE_CONTRACT)
    );
}

#[test]
fn compact_stale_source_or_hard_isolation_claim_is_refused() {
    let mut fx = TempFixture::new();
    let base_proof = fx.compact_proof();
    for (key, bad_val) in [
        ("core_sha256", json!("0".repeat(64))),
        ("resource_contract", json!("hard-isolation")),
        ("version", json!(2)),
    ] {
        let mut proof = base_proof.clone();
        proof[key] = bad_val;
        fx.record["compact"] = proof;
        fx.save();
        let err = staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock")
            .unwrap_err();
        assert!(err.contains("compact"), "{key}: {err}");
    }
    // A listed input outside the fixed inputs and the declared core closure is refused
    // (main 46f45822's "compact proof source closure" rule, carried into the Rust stager).
    let mut proof = base_proof.clone();
    fs::write(fx.source.join("unreviewed.txt"), "unreviewed input").unwrap();
    proof["sources"]["unreviewed.txt"] =
        json!(staging::sha256_file(&fx.source.join("unreviewed.txt")).unwrap());
    fx.record["compact"] = proof;
    fx.save();
    let err =
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap_err();
    assert!(err.contains("compact"), "unreviewed input: {err}");
    fx.record["compact"] = base_proof;
    fx.save();
    fs::write(
        fx.source.join("native/application_core/src/lib.rs"),
        "changed",
    )
    .unwrap();
    let err =
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap_err();
    assert!(err.contains("compact"), "{err}");
}

#[test]
fn undeclared_stray_core_source_is_outside_the_compact_closure() {
    // The closure is each core crate's declared module tree; an untracked stray `.rs`
    // must not refuse a valid proof, while declaring it (editing lib.rs) must.
    let mut fx = TempFixture::new();
    let proof = fx.compact_proof();
    fx.record["compact"] = proof;
    fx.save();
    fs::write(
        fx.source.join("native/pure_core/src/stray.rs"),
        "pub fn stray() {}",
    )
    .unwrap();
    staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap();
    assert!(
        !staging::compact_source_paths(&fx.source)
            .unwrap()
            .iter()
            .any(|p| p.ends_with("stray.rs"))
    );
    fs::write(
        fx.source.join("native/pure_core/src/lib.rs"),
        "mod stray;\n",
    )
    .unwrap();
    let err =
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap_err();
    assert!(err.contains("compact"), "{err}");
}

#[test]
fn matching_lifetime_proof_survives_compaction() {
    let mut fx = TempFixture::new();
    let proof = fx.lifetime_proof();
    fx.record["master_lifetime"] = proof.clone();
    fx.save();
    staging::stage(
        &fx.source,
        &fx.native,
        &fx.app,
        "linux-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap();
    let compact: Value = serde_json::from_str(
        &fs::read_to_string(fx.app.join("narwhal3d/native/document-observer/build.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(compact.get("master_lifetime"), Some(&proof));
}

#[test]
fn absent_proof_stays_conservative() {
    let fx = TempFixture::new();
    staging::stage(
        &fx.source,
        &fx.native,
        &fx.app,
        "linux-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap();
    let compact: Value = serde_json::from_str(
        &fs::read_to_string(fx.app.join("narwhal3d/native/document-observer/build.json")).unwrap(),
    )
    .unwrap();
    assert!(compact.get("master_lifetime").is_none());
}

#[test]
fn tampered_or_partial_lifetime_proof_refuses() {
    let mut fx = TempFixture::new();
    let proof = fx.lifetime_proof();
    let proof_map = proof.as_object().unwrap();
    for key in proof_map.keys() {
        for removal in [true, false] {
            let mut changed = proof_map.clone();
            if removal {
                changed.remove(key);
            } else {
                changed.insert(key.clone(), json!("tampered"));
            }
            fx.record["master_lifetime"] = Value::Object(changed);
            fx.save();
            let err =
                staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock")
                    .unwrap_err();
            assert!(
                err.contains("master lifetime qualification"),
                "{key}/{removal}: {err}"
            );
        }
    }
    let checks_map = proof["checks"].as_object().unwrap();
    for key in checks_map.keys() {
        let mut changed = proof.clone();
        changed["checks"].as_object_mut().unwrap().remove(key);
        fx.record["master_lifetime"] = changed;
        fx.save();
        let err = staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock")
            .unwrap_err();
        assert!(
            err.contains("master lifetime qualification"),
            "{key}: {err}"
        );
    }
    assert!(!fx.app.exists());
}

#[test]
fn windows_cannot_package_lifetime_proof() {
    let fx = TempFixture::new();
    let (directory, core) = fx.windows_pair();
    let receipt = directory.join("build.json");
    let mut record: Value = serde_json::from_str(&fs::read_to_string(&receipt).unwrap()).unwrap();
    record["master_lifetime"] = fx.lifetime_proof();
    fs::write(&receipt, serde_json::to_string(&record).unwrap()).unwrap();
    let err = staging::validate(
        &fx.source,
        &fx.native,
        "windows-x86_64",
        Some(&directory),
        Some(&core),
        "stock",
    )
    .unwrap_err();
    assert!(err.contains("master lifetime qualification"), "{err}");
}

#[test]
fn changed_binary_refuses() {
    let fx = TempFixture::new();
    fs::write(&fx.library, b"changed").unwrap();
    let err = staging::stage(
        &fx.source,
        &fx.native,
        &fx.app,
        "linux-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap_err();
    assert!(err.contains("qualified control"), "{err}");
    assert!(!fx.app.exists());
}

#[test]
fn unqualified_platform_refuses_before_output() {
    let fx = TempFixture::new();
    for platform in ["freebsd-x86_64", "macos-arm64"] {
        let err = staging::stage(
            &fx.source, &fx.native, &fx.app, platform, None, None, "stock",
        )
        .unwrap_err();
        assert!(err.contains("not runtime-qualified"), "{platform}: {err}");
    }
    assert!(!fx.app.exists());
}

#[test]
fn missing_integration_or_changed_source_refuses() {
    let mut fx = TempFixture::new();
    fx.record["integration"]["loader"]["status"] = json!("unmeasured");
    fx.save();
    let err =
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap_err();
    assert!(err.contains("integration qualification"), "{err}");

    fx.record["integration"]["loader"]["status"] = json!("GREEN");
    fx.save();
    fs::write(
        fx.source.join("narwhal3d/native_object_registry.py"),
        "changed",
    )
    .unwrap();
    let err =
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap_err();
    assert!(err.contains("source mismatch"), "{err}");
}

#[test]
fn changed_core_pair_refuses() {
    let fx = TempFixture::new();
    fs::write(
        fx.native.join("libnarwhal_application_core.so"),
        b"different core",
    )
    .unwrap();
    let err =
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap_err();
    assert!(err.contains("pair differs"), "{err}");
}

#[test]
fn hosts_and_names_cover_exactly_linux_and_windows() {
    assert_eq!(
        staging::hosts(),
        BTreeMap::from([
            ("linux-x86_64", HOST_LINUX_X86_64),
            ("windows-x86_64", HOST_WINDOWS_X86_64),
        ])
    );
    assert_eq!(
        staging::libraries(),
        BTreeMap::from([
            ("linux-x86_64", "_narwhal_document_observer.so"),
            ("windows-x86_64", "_narwhal_document_observer.pyd"),
        ])
    );
    assert_eq!(
        staging::cores(),
        BTreeMap::from([
            ("linux-x86_64", "libnarwhal_application_core.so"),
            ("windows-x86_64", "narwhal_application_core.dll"),
        ])
    );
}

#[test]
fn selected_host_enforces_explicit_sdk_source_and_platform() {
    assert_eq!(
        staging::selected_host("linux-x86_64", "stock").unwrap(),
        HOST_LINUX_X86_64
    );
    assert_eq!(
        staging::selected_host("linux-x86_64", "snapshot").unwrap(),
        SNAPSHOT_HOST_LINUX_X86_64
    );
    assert_eq!(
        staging::selected_host("windows-x86_64", "stock").unwrap(),
        HOST_WINDOWS_X86_64
    );
    for (plat, mode) in [
        ("windows-x86_64", "snapshot"),
        ("darwin-arm64", "snapshot"),
        ("linux-x86_64", "automatic"),
    ] {
        assert!(staging::selected_host(plat, mode).is_err(), "{plat}/{mode}");
    }
}

#[test]
fn linux_defaults_still_read_the_native_directory() {
    let fx = TempFixture::new();
    let (library, _) =
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap();
    assert_eq!(
        library,
        fx.native
            .join("document-observer")
            .join("_narwhal_document_observer.so")
    );
}

#[test]
fn windows_defaults_read_the_native_directory_and_core_name() {
    let fx = TempFixture::new();
    let (directory, core) = fx.windows_pair();
    let target = fx.native.join("document-observer");
    fs::copy(
        directory.join("_narwhal_document_observer.pyd"),
        target.join("_narwhal_document_observer.pyd"),
    )
    .unwrap();
    fs::copy(directory.join("build.json"), target.join("build.json")).unwrap();
    fs::copy(&core, fx.native.join("narwhal_application_core.dll")).unwrap();
    let (library, _) = staging::validate(
        &fx.source,
        &fx.native,
        "windows-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap();
    assert_eq!(library, target.join("_narwhal_document_observer.pyd"));
}

#[test]
fn windows_default_refuses_when_pyd_is_absent() {
    let fx = TempFixture::new();
    let err = staging::validate(
        &fx.source,
        &fx.native,
        "windows-x86_64",
        None,
        None,
        "stock",
    )
    .unwrap_err();
    assert!(
        err.contains("missing regular document observer input: _narwhal_document_observer.pyd"),
        "{err}"
    );
}

#[test]
fn windows_pair_stages_from_explicit_directories() {
    let fx = TempFixture::new();
    let (directory, core) = fx.windows_pair();
    let result = staging::stage(
        &fx.source,
        &fx.native,
        &fx.app,
        "windows-x86_64",
        Some(&directory),
        Some(&core),
        "stock",
    )
    .unwrap();
    let dest = fx.app.join("narwhal3d/native/document-observer");
    assert_eq!(
        result.sha256,
        staging::sha256_file(&directory.join("_narwhal_document_observer.pyd")).unwrap()
    );
    assert_eq!(
        fs::read(dest.join("_narwhal_document_observer.pyd")).unwrap(),
        fs::read(directory.join("_narwhal_document_observer.pyd")).unwrap()
    );
    assert!(!dest.join("_narwhal_document_observer.so").exists());
    let shipped = fs::read_to_string(dest.join("build.json")).unwrap();
    assert!(!shipped.contains("C:/private"));
}

#[test]
fn windows_receipt_with_linux_host_refuses() {
    let fx = TempFixture::new();
    let (directory, core) = fx.windows_pair();
    let receipt = directory.join("build.json");
    let mut record: Value = serde_json::from_str(&fs::read_to_string(&receipt).unwrap()).unwrap();
    record["host"]["sha256"] = json!(HOST_LINUX_X86_64);
    fs::write(&receipt, serde_json::to_string(&record).unwrap()).unwrap();
    let err = staging::validate(
        &fx.source,
        &fx.native,
        "windows-x86_64",
        Some(&directory),
        Some(&core),
        "stock",
    )
    .unwrap_err();
    assert!(err.contains("dependency/host pair"), "{err}");
}

#[test]
fn windows_core_override_must_match_the_qualified_core() {
    let fx = TempFixture::new();
    let (directory, core) = fx.windows_pair();
    fs::write(&core, b"different core").unwrap();
    let err = staging::validate(
        &fx.source,
        &fx.native,
        "windows-x86_64",
        Some(&directory),
        Some(&core),
        "stock",
    )
    .unwrap_err();
    assert!(err.contains("pair differs"), "{err}");
}

#[test]
fn observer_stage_cli_validates_and_stages_end_to_end() {
    // The CLI is `narwhal-source-tools observer-stage`; its entry point is called
    // directly so the test needs no second binary.
    let fx = TempFixture::new();
    let (directory, core) = fx.windows_pair();
    let arg = |p: &Path| p.to_string_lossy().into_owned();
    let run = |args: &[String]| narwhal_source_tools::windows_assemble::observer_stage_main(args);
    let stage = |app: &Path, sdk: &str| {
        run(&[
            "stage".into(),
            "--source-root".into(),
            arg(&fx.source),
            "--native-dir".into(),
            arg(&fx.native),
            "--app-root".into(),
            arg(app),
            "--platform".into(),
            "windows-x86_64".into(),
            "--observer-dir".into(),
            arg(&directory),
            "--core-path".into(),
            arg(&core),
            "--sdk-source".into(),
            sdk.into(),
        ])
    };
    let refused = fx.root.join("refused-app");
    assert_eq!(
        stage(&refused, "snapshot"),
        2,
        "Windows has no snapshot host"
    );
    assert!(!refused.join("narwhal3d/native/document-observer").exists());
    assert_eq!(stage(&fx.app, "stock"), 0);
    let staged = fx.app.join("narwhal3d/native/document-observer");
    assert_eq!(
        staging::sha256_file(&staged.join("_narwhal_document_observer.pyd")).unwrap(),
        staging::sha256_file(&directory.join("_narwhal_document_observer.pyd")).unwrap()
    );
    assert!(staged.join("build.json").is_file());
    assert_eq!(run(&["selected-host".into()]), 2, "--platform is required");
}

#[test]
fn native_abi_is_part_of_qualified_binary_pair() {
    let mut fx = TempFixture::new();
    // An old single-library receipt cannot admit the new dependency.
    fx.record["entries"][0]
        .as_object_mut()
        .unwrap()
        .remove("native_abi_sha256");
    fx.save();
    assert!(
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").is_err()
    );
}

#[test]
fn native_abi_replacement_and_sources_cannot_inherit_old_proofs() {
    let mut fx = TempFixture::new();
    fx.record["compact"] = fx.compact_proof();
    fx.record["master_lifetime"] = fx.lifetime_proof();
    fx.save();
    staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap();
    let abi = fx.library.with_file_name("libnarwhal_document_observer.so");
    fs::write(&abi, b"replacement ABI").unwrap();
    assert!(
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").is_err()
    );
    // Even fresh ordinary admission does not confer the old compact/lifetime proofs.
    fx.record["entries"][0]["native_abi_sha256"] = json!(staging::sha256_file(&abi).unwrap());
    let compact = fx
        .record
        .as_object_mut()
        .unwrap()
        .remove("compact")
        .unwrap();
    fx.save();
    assert!(
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").is_err(),
        "stale lifetime proof must independently refuse"
    );
    fx.record["compact"] = compact;

    fx.save();
    assert!(
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").is_err()
    );
    fx.record.as_object_mut().unwrap().remove("master_lifetime");
    fx.save();
    assert!(
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").is_err()
    );
    fx.record.as_object_mut().unwrap().remove("compact");
    fx.save();
    staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").unwrap();
    fs::write(
        fx.source.join("native/document_observer/src/lib.rs"),
        b"changed native code",
    )
    .unwrap();
    assert!(
        staging::validate(&fx.source, &fx.native, "linux-x86_64", None, None, "stock").is_err()
    );
}
