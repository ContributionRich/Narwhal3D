//! Real mutants of the Rust Linux release verifier, assembler and ui-core probe (the
//! port of the mutants spike/test_linux_release.py and the release suites ran). Each mutant must turn the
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
        "linux_release.rs",
        "|| application[\"exports\"] != json!(APPLICATION_CORE_EXPORTS.to_vec())",
        "|| false",
    ),
    ("linux_release.rs", "    if actual != expected {\n        return Err(format!(\n            \"packaged native", "    if false && actual != expected {\n        return Err(format!(\n            \"packaged native"),
    ("linux_assemble.rs", "    if actual != expected {\n        return Err(format!(\"{name} ABI", "    if false && actual != expected {\n        return Err(format!(\"{name} ABI"),
    ("linux_release.rs", "for name in PURE_CORE_PROBES {\n        host.pure_probe(", "for name in &PURE_CORE_PROBES[1..] {\n        host.pure_probe("),
    (
        "linux_release.rs",
        "if !binary_contains(&binary, HOST_BUILD_FEATURES_MARKER.as_bytes())? {",
        "if false {",
    ),
    ("linux_release.rs", "|| value == \"..\" || parts.contains(&\"..\")", ""),
    ("ui_core_probe.rs", "(39, 56), (40, 55)", "(40, 56)"),
    ("ui_core_probe.rs", "if identity != &Value::Object(ui_core_identity()) {", "if false {"),
    ("windows_assemble.rs", "if platform != \"linux-x86_64\" || proof != &expected {", "if platform != \"linux-x86_64\" {"),
    (
        "linux_assemble.rs",
        "    for name in PACKAGED_ACCELERATORS {\n        copy_file(",
        "    for name in &PACKAGED_ACCELERATORS[1..] {\n        copy_file(",
    ),
    ("linux_release.rs", "if actual.get(path).map(|e| &e[\"type\"]) != Some(&json!(kind)) {", "if false {"),
    // The packaged native host replaces the retired runtime's export/ABI/import probes.
    ("linux_release.rs", "    if features != HOST_BUILD_FEATURES_MARKER {", "    if false {"),
    ("linux_release.rs", "!= Some(HOST_PREFLIGHT_PASSED) {", "== None {"),
    ("linux_release.rs", "        if identity.contains_key(retired) {", "        if false {"),
    ("linux_release.rs", "    if under(value, \"usr/lib/narwhal3d/tools\") {", "    if false {"),
    ("linux_release.rs", "    if fs::symlink_metadata(app_root.join(\"tools\")).is_ok() {", "    if false {"),
    ("linux_assemble.rs", "        if under(&relative, &tools) {", "        if false {"),
];

#[test]
fn linux_release_guards_are_red_then_restored_green() {
    let original = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch =
        std::env::temp_dir().join(format!("linux-release-mutants-{}", std::process::id()));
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
            "linux_release::tests::",
            "--",
            // Reads the whole repository, which the scratch copy does not hold.
            "--skip",
            "repo_",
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
