//! Real mutants of the Rust Windows release verifier and assembler (the port of
//! the inspect/patch mutants the Python suites ran). Each mutant must turn the
//! unit tests RED, and the restored source must pass again.
mod mutation_build;
use narwhal_source_tools::pure_gate as gate;
use std::{fs, path::Path};

fn copy(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for e in fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if e.file_name() == "target" {
            continue;
        }
        assert!(!p.is_symlink());
        if p.is_dir() {
            copy(&p, &dst.join(e.file_name()))
        } else {
            fs::copy(p, dst.join(e.file_name())).unwrap();
        }
    }
}

const MUTANTS: &[(&str, &str, &str)] = &[
    (
        "windows_release.rs",
        "if data[offset..offset + 6] != leaf[..] {",
        "if false && data[offset..offset + 6] != leaf[..] {",
    ),
    (
        "windows_release.rs",
        "if public_sorted != expected {",
        "if false && public_sorted != expected {",
    ),
    (
        "windows_release.rs",
        "if !unpinned.is_empty() {",
        "if false && !unpinned.is_empty() {",
    ),
    (
        "windows_release.rs",
        "if identity.exports != PLATFORM_CORE_EXPORTS {",
        "if false && identity.exports != PLATFORM_CORE_EXPORTS {",
    ),
    (
        "windows_release.rs",
        "            || parts.contains(&\"..\")\n            || parts.is_empty()",
        "            || parts.is_empty()",
    ),
    (
        "windows_release.rs",
        "if receipt != expected {",
        "if false && receipt != expected {",
    ),
    (
        "windows_assemble.rs",
        "|| record[\"host\"][\"sha256\"] != json!(host_hash)",
        "|| false",
    ),
    (
        "windows_assemble.rs",
        "parts.contains(&\"..\") || parts.is_empty()",
        "parts.is_empty()",
    ),
    // A3: the native host must carry the exact + dialogs release marker.
    (
        "windows_release.rs",
        "\"narwhal-host.exe\" if !contains(&data, HOST_BUILD_FEATURES_MARKER) => {",
        "\"narwhal-host.exe\" if false => {",
    ),
    (
        "windows_assemble.rs",
        "if !contains(&data, HOST_BUILD_FEATURES_MARKER) {",
        "if false {",
    ),
    // A3: a stale Blender runtime is refused, not merely no longer required.
    (
        "windows_release.rs",
        "if parts.first() == Some(&RETIRED_RUNTIME_DIR) {",
        "if false {",
    ),
];

#[test]
fn windows_release_guards_are_red_then_restored_green() {
    let original = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch =
        std::env::temp_dir().join(format!("windows-release-mutants-{}", std::process::id()));
    assert!(!scratch.exists());
    let crate_ = scratch.join("native/source_tools");
    copy(original, &crate_);
    mutation_build::copy_compile_inputs(original, &scratch);
    let target = scratch.join("target");
    let run = || {
        mutation_build::invalidate(&crate_, &target);
        let args: Vec<String> = [
            "cargo",
            "test",
            "--profile",
            "mutation",
            "--offline",
            "--locked",
            "-j2",
            "--manifest-path",
            &crate_.join("Cargo.toml").display().to_string(),
            "--target-dir",
            &target.display().to_string(),
            "--lib",
            "windows_release::tests::",
            "--",
            // Reads the whole repository, which the scratch copy does not hold.
            "--skip",
            "pinned_protocols_are_those_of_their_producers",
            "--skip",
            "host_marker_is_the_hosts_own_release_literal",
            "--skip",
            "windows_builder_builds_the_release_native_host_not_blender",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
        env.insert(
            "NARWHAL_SOURCE_TEST_ROOT".into(),
            scratch.display().to_string(),
        );
        env.insert("RUSTFLAGS".into(), "-Awarnings".into());
        let (code, out, err) = gate::execute(&args, &scratch, Some(&env), None, 600).unwrap();
        assert!(
            err.contains("Compiling narwhal-source-tools"),
            "missing source compilation: {out}{err}"
        );
        (code, format!("{out}{err}"))
    };
    let (code, out) = run();
    assert_eq!(code, 0, "baseline: {out}");
    for (file, anchor, mutant) in MUTANTS {
        let path = crate_.join("src").join(file);
        let before = fs::read_to_string(&path).unwrap();
        assert_eq!(before.matches(anchor).count(), 1, "anchor {anchor:?}");
        fs::write(&path, before.replacen(anchor, mutant, 1)).unwrap();
        let (code, out) = run();
        assert_ne!(code, 0, "mutant survived: {anchor:?}\n{out}");
        assert!(
            out.contains("panicked at"),
            "{anchor:?} not a test failure: {out}"
        );
        fs::write(&path, &before).unwrap();
        println!("killed: {file}: {anchor:?}");
    }
    let (code, out) = run();
    assert_eq!(code, 0, "restored: {out}");
    fs::remove_dir_all(&scratch).unwrap();
}
