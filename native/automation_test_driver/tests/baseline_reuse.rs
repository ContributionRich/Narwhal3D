//! Actual Cargo dependency reuse with two path-distinct pristine producers.
use std::{fs, path::Path, process::Command};

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn cargo(crate_dir: &Path, target: &Path, filter: Option<&str>) -> Vec<serde_json::Value> {
    let mut command = Command::new("cargo");
    command
        .args(["test", "--offline", "--message-format=json", "-j", "1"])
        .arg("--manifest-path")
        .arg(crate_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target);
    if let Some(filter) = filter {
        command.args(["--lib", filter]);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

#[test]
fn plan_baseline_reuses_dependencies_without_skipping_producer_tests() {
    let source = include_str!("../src/main.rs");
    assert!(source.contains("self.cargo(&original, target, \"test\", None)?"));
    assert!(!source.contains("target.join(\"full-tests\")"));
    assert_eq!(
        source
            .matches("r.baseline(&base, &baseline_target, &suite, filter)?;")
            .count(),
        2,
        "both baseline executions must remain"
    );
    let scratch = std::env::temp_dir().join(format!("baseline-reuse-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let dep = scratch.join("dependency");
    write(
        &dep.join("Cargo.toml"),
        "[package]\nname='reuse-dependency'\nversion='0.1.0'\nedition='2024'\n",
    );
    write(&dep.join("src/lib.rs"), "pub fn value() -> u8 { 7 }\n");
    for name in ["captured", "original"] {
        let dir = scratch.join(name);
        write(
            &dir.join("Cargo.toml"),
            "[package]\nname='reuse-producer'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nreuse-dependency={path='../dependency'}\n",
        );
        write(
            &dir.join("src/lib.rs"),
            "pub fn value() -> u8 { reuse_dependency::value() }\n#[test] fn baseline() { assert_eq!(value(), 7); }\n",
        );
    }
    let original = scratch.join("original");
    write(
        &original.join("tests/full.rs"),
        "#[test] fn integration() { assert_eq!(reuse_producer::value(), 7); }\n",
    );
    let target = scratch.join("pristine-target");
    let first = cargo(&scratch.join("captured"), &target, Some("baseline"));
    assert!(first.iter().any(|row| row["reason"] == "compiler-artifact"
        && row["target"]["name"] == "reuse_dependency"
        && row["fresh"] == false));
    let second = cargo(&original, &target, None);
    assert!(second.iter().any(|row| row["reason"] == "compiler-artifact"
        && row["target"]["name"] == "reuse_dependency"
        && row["fresh"] == true));
    assert!(
        second
            .iter()
            .any(|row| row["reason"] == "compiler-artifact" && row["target"]["name"] == "full"),
        "full integration harness must remain"
    );
    // A changed original must fail despite the shared cache, not reuse captured GREEN.
    write(
        &original.join("src/lib.rs"),
        "pub fn value() -> u8 { 8 }\n#[test] fn baseline() { assert_eq!(value(), 7); }\n",
    );
    let red = Command::new("cargo")
        .args(["test", "--offline", "-j", "1", "--manifest-path"])
        .arg(original.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .output()
        .unwrap();
    assert_eq!(red.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&red.stdout).contains("FAILED"));
    write(
        &original.join("src/lib.rs"),
        "pub fn value() -> u8 { reuse_dependency::value() }\n#[test] fn baseline() { assert_eq!(value(), 7); }\n",
    );
    cargo(&original, &target, None);
    fs::remove_dir_all(scratch).unwrap();
}
