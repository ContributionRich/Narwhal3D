//! Document observer staging contracts (moved from the retired legacy Windows assembler
//! tests). `tests/windows_release_mutations.rs` recompiles real faults against these.
use super::*;
use crate::release_common::Scratch;
use sha2::{Digest, Sha256};

fn scratch() -> Scratch {
    Scratch::new(&std::env::temp_dir(), "nw-observer-stage-test-").unwrap()
}
fn put(path: &Path, data: &[u8]) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    path.to_path_buf()
}
fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

const LINUX: &str = "linux-x86_64";

/// A Linux stock-SDK observer pair (the only admitted host since the Windows `.pyd`
/// host was retired with the Python-hosted Windows bundle).
fn observer_fixture(root: &Path, platform_host: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let source = root.join("source");
    for (relative, data) in [
        (
            "native/document_observer/observer.cpp",
            b"observer\n".as_slice(),
        ),
        ("narwhal3d/native_object_registry.py", b"registry\n"),
        ("narwhal3d/native_document_observer.py", b"loader\n"),
    ] {
        put(&source.join(relative), data);
    }
    for relative in OBSERVER_ABI_SOURCES {
        put(&source.join(relative), relative.as_bytes());
    }
    let native_sources: Map<String, Value> = OBSERVER_ABI_SOURCES
        .iter()
        .map(|p| (p.to_string(), json!(sha(p.as_bytes()))))
        .collect();
    let native = root.join("runtime-bin");
    let core = put(&native.join("libnarwhal_application_core.so"), b"core");
    let observer = root.join("stage-input");
    put(
        &observer.join("_narwhal_document_observer.so"),
        b"observer-so",
    );
    put(
        &observer.join("libnarwhal_document_observer.so"),
        b"native ABI",
    );
    let receipt = json!({
        "upstream_sdist_sha256": OBSERVER_SDIST, "scope": "fixture", "pid": 1,
        "source_sha256": sha(b"observer\n"), "native_sources": native_sources,
        "host": {"version": "8.35.0", "sha256": platform_host,
                 "cache_tag": "cpython-313", "soabi": "fixture", "extension": "fixture"},
        "entries": [{"label": "control", "status": "GREEN", "sha256": sha(b"observer-so"),
                     "native_abi_sha256": sha(b"native ABI"), "library": "x"},
                    {"label": "restored", "status": "GREEN", "sha256": sha(b"observer-so"),
                     "native_abi_sha256": sha(b"native ABI"), "library": "x"}],
        "integration": {"loader": {"status": "GREEN"}, "registry": {"status": "GREEN"},
                        "core_sha256": sha(b"core"), "adapter_sha256": sha(b"registry\n"),
                        "loader_sha256": sha(b"loader\n")},
    });
    put(&observer.join("build.json"), receipt.to_string().as_bytes());
    (source, native, observer, core)
}

#[test]
fn observer_staging_is_platform_bound_and_relocation_safe() {
    let dir = scratch();
    let host = OBSERVER_HOSTS[0].1;
    let (source, native, observer, core) = observer_fixture(&dir.0, host);
    let app = dir.0.join("app");
    let record =
        stage_observer(&source, &native, &app, LINUX, Some(&observer), Some(&core)).unwrap();
    assert_eq!(record["sha256"], json!(sha(b"observer-so")));
    let staged = app.join("narwhal3d/native/document-observer");
    assert_eq!(
        fs::read(staged.join("_narwhal_document_observer.so")).unwrap(),
        b"observer-so"
    );
    let build: Value =
        serde_json::from_slice(&fs::read(staged.join("build.json")).unwrap()).unwrap();
    assert!(build.get("pid").is_none() && build.get("scope").is_none());
    assert_eq!(build["host"]["sha256"], json!(host));
    assert!(build["host"].get("extension").is_none());
    assert_eq!(build["entries"][0]["label"], json!("control"));
    assert!(build["entries"][0].get("library").is_none());
    assert!(
        stage_observer(&source, &native, &app, LINUX, Some(&observer), Some(&core)).is_err(),
        "destination exists"
    );
    // The staged platform is load-bearing: no other platform has an admitted host,
    // the retired Windows `.pyd` host included.
    let wrong = dir.0.join("wrong-app");
    for platform in ["windows-x86_64", "macos-arm64"] {
        assert!(
            stage_observer(
                &source,
                &native,
                &wrong,
                platform,
                Some(&observer),
                Some(&core)
            )
            .is_err(),
            "{platform}"
        );
    }
    assert!(!wrong.join("narwhal3d/native/document-observer").exists());
    put(&core, b"other core");
    assert!(stage_observer(
        &source,
        &native,
        &dir.0.join("app2"),
        LINUX,
        Some(&observer),
        Some(&core)
    )
    .is_err());
    put(&core, b"core");
    put(
        &source.join("narwhal3d/native_document_observer.py"),
        b"edited loader\n",
    );
    assert!(stage_observer(
        &source,
        &native,
        &dir.0.join("app3"),
        LINUX,
        Some(&observer),
        Some(&core)
    )
    .is_err());
}

#[test]
fn observer_receipt_must_name_the_platform_host() {
    // A receipt qualified against the snapshot-SDK host may not stage as the stock host:
    // the host pair, not just the sdist, is load-bearing.
    let dir = scratch();
    let (source, native, observer, core) = observer_fixture(&dir.0, OBSERVER_SNAPSHOT_HOST.1);
    let app = dir.0.join("app");
    let refused = stage_observer(&source, &native, &app, LINUX, Some(&observer), Some(&core));
    assert_eq!(
        refused.unwrap_err(),
        "observer dependency/host pair is not qualified"
    );
    assert!(!app.join("narwhal3d/native/document-observer").exists());
}
