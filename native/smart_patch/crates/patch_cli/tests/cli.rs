//! End-to-end tests of the `patch_cli` binary.

use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_patch_cli")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("run patch_cli")
}

#[test]
fn help_lists_commands() {
    let out = run(&["--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for cmd in ["solve", "render", "fuzz", "bench", "report", "demo"] {
        assert!(text.contains(cmd), "missing {cmd} in help");
    }
}

#[test]
fn demo_prints_a_parsable_spec() {
    let out = run(&["demo", "four"]);
    assert!(out.status.success());
    let spec: patch_core::spec::PatchSpec = serde_json::from_slice(&out.stdout).expect("spec JSON");
    assert_eq!(spec.edges.len(), 4);
}

#[test]
fn solve_prints_a_result() {
    let out = run(&["solve", "--demo", "four"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.get("surface").is_some());
    assert!(v["metrics"]["max_deviation"].as_f64().unwrap() < 1e-9);
}

#[test]
fn render_writes_a_ppm() {
    let path = std::env::temp_dir().join(format!("smart-patch-cli-{}.ppm", std::process::id()));
    let out = run(&[
        "render",
        "--demo",
        "four",
        "--width",
        "64",
        "--height",
        "48",
        "--out",
        path.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"P6\n64 48\n255\n"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn small_fuzz_run_is_clean() {
    let out = run(&["fuzz", "--cases", "5", "--seed", "3"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("panics 0"), "{text}");
    assert!(text.contains("non-finite 0"), "{text}");
}

#[test]
fn invalid_input_is_reported() {
    let out = run(&["solve", "--demo", "does-not-exist"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown demo"));
}
