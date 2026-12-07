//! Source closure regression for the combined optional backend; no private inputs.
use narwhal_source_tools::{config, public_files, strings};
use std::{collections::BTreeSet, path::Path};
const SOURCES: &[&str] = &[
    "native/automation_core/tests/verify_current_geometry.rs",
    "spike/test_ai_verify_geometry.py",
    "native/document_mirror/src/snapshot.rs",
    "native/document_mirror/test_reference_transfer.cpp",
    "native/document_observer/test_compact_fixture.h",
    "native/document_observer/test_compact_host.py",
    "native/document_observer/tests/.gitignore",
    "native/document_observer/tests/Cargo.toml",
    "native/document_observer/tests/Cargo.lock",
    "native/document_observer/tests/model_fixture.cpp",
    "native/document_observer/tests/src/main.rs",
    "native/document_observer/tests/src/bin/model_bounds.rs",
    "native/document_observer/tests/src/bin/qualify.rs",
    "native/source_tools/src/snapshot_package.rs",
    "native/source_tools/src/snapshot_provenance.rs",
    "native/source_tools/tests/backend_integration.rs",
    "packaging/linux-x86_64-snapshot-sdk.json",
    "rhino3dm_patches/test_snapshot_abi.cpp",
    "rhino3dm_patches/test_snapshot_bounds.cpp",
    "rhino3dm_patches/test_snapshot_recovery.rs",
    "spike/test_document_registry_compact.py",
];
fn missing(required: &BTreeSet<String>, public: &BTreeSet<String>) -> Vec<&'static str> {
    SOURCES
        .iter()
        .copied()
        .filter(|p| !required.contains(*p) || !public.contains(*p))
        .collect()
}
#[test]
fn combined_backend_sources_cannot_be_omitted_from_either_inventory() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let config = config();
    let required: BTreeSet<_> = strings(&config["REQUIRED"]).into_iter().collect();
    let public: BTreeSet<_> = public_files(root, &config).unwrap().into_iter().collect();
    assert!(
        missing(&required, &public).is_empty(),
        "unregistered backend source: {:?}",
        missing(&required, &public)
    );
    for path in SOURCES {
        assert!(root.join(path).is_file());
        let mut omitted = required.clone();
        omitted.remove(*path);
        assert_eq!(
            missing(&omitted, &public),
            [*path],
            "audit omission survived"
        );
        let mut omitted = public.clone();
        omitted.remove(*path);
        assert_eq!(
            missing(&required, &omitted),
            [*path],
            "publication omission survived"
        );
    }
}
