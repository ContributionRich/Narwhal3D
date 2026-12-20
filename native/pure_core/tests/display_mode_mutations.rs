//! Opt-in Rust mutation of the registered diagnostic display modes (#1119).
//! Run:
//!
//! ```text
//! NARWHAL_DISPLAY_MODE_MUTATIONS=1 cargo +1.95.0 test --manifest-path native/pure_core/Cargo.toml \
//!     --test display_mode_mutations -- --nocapture
//! ```
//!
//! The focused style test must be GREEN on the untouched copy, RED with a real
//! assertion failure for every Rust-owned shader constant changed below, and
//! GREEN again once the copy is restored. The working tree is never modified.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

/// `(label, anchor, mutant)` rows; each anchor must occur exactly once.
const MUTANTS: &[(&str, &str, &str)] = &[
    (
        "diffuse-ambient-changed",
        "pub const DIFFUSE_AMBIENT: f64 = 0.18;",
        "pub const DIFFUSE_AMBIENT: f64 = 0.19;",
    ),
    (
        "zebra-stripe-frequency-changed",
        "pub const ZEBRA_STRIPE_FREQUENCY: f64 = 9.0;",
        "pub const ZEBRA_STRIPE_FREQUENCY: f64 = 8.0;",
    ),
    (
        "curvature-scale-changed",
        "pub const CURVATURE_SCALE: f64 = 12.0;",
        "pub const CURVATURE_SCALE: f64 = 11.0;",
    ),
    (
        "min-radius-ramp-inverted",
        "pub const MIN_RADIUS_RAMP_LOW: [f64; 4] = [0.85, 0.10, 0.08, 1.0];",
        "pub const MIN_RADIUS_RAMP_LOW: [f64; 4] = [0.10, 0.25, 0.75, 1.0];",
    ),
];
const TEST: &str = "display_modes::tests::diagnostic_styles_are_rust_owned_and_reject_catalog_ids";

fn copy_dir(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let to = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// Copy only what a `--lib` build needs: the sources, the fixtures the unit
/// tests include, and the cargo metadata.
fn copy_crate(source: &Path, dest: &Path) {
    copy_dir(&source.join("src"), &dest.join("src"));
    copy_dir(&source.join("tests/fixtures"), &dest.join("tests/fixtures"));
    for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
        fs::copy(source.join(name), dest.join(name)).unwrap();
    }
}

fn run(root: &Path, label: &str, green: bool) {
    let output = Command::new("cargo")
        .args(["test", "--offline", "--locked", "--manifest-path"])
        .arg(root.join("crate/Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .args(["-j", "1", "--lib", TEST, "--", "--exact", "--nocapture"])
        .output()
        .unwrap();
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::write(root.join(format!("{label}.log")), &combined).unwrap();
    if green {
        assert!(
            output.status.success() && combined.contains("1 passed"),
            "{label} was not GREEN: {combined}"
        );
    } else {
        assert!(
            output.status.code() == Some(101)
                && combined.contains("test result: FAILED")
                && combined.contains("... FAILED")
                && combined.contains("panicked at")
                && !combined.contains("0 passed; 0 failed"),
            "{label} did not produce an actual assertion RED (not a compile failure): {combined}"
        );
    }
    println!(
        "{label}: {}",
        if green {
            "GREEN"
        } else {
            "RED (assertion failure, not compile failure)"
        }
    );
}

#[test]
fn diagnostic_style_mutations_go_red_and_restored_control_green() {
    // Opt-in (bounded, builds external scratch copies): the pure-core gate requires every
    // integration suite to run with 0 ignored, so the qualification is gated by env instead.
    if std::env::var_os("NARWHAL_DISPLAY_MODE_MUTATIONS").is_none() {
        eprintln!(
            "skipped: set NARWHAL_DISPLAY_MODE_MUTATIONS=1 to run the mutation qualification"
        );
        return;
    }
    let root: PathBuf = std::env::temp_dir().join(format!(
        "narwhal-display-mode-mutants-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    copy_crate(Path::new(env!("CARGO_MANIFEST_DIR")), &root.join("crate"));
    println!("private mutation logs: {}", root.display());

    let source = root.join("crate/src/display_modes.rs");
    let original = fs::read_to_string(&source).unwrap();

    run(&root, "control-before", true);
    for (label, anchor, mutant) in MUTANTS {
        assert_eq!(
            original.matches(anchor).count(),
            1,
            "{label} mutation anchor"
        );
        fs::write(&source, original.replace(anchor, mutant)).unwrap();
        run(&root, label, false);
        fs::write(&source, &original).unwrap();
    }
    run(&root, "control-restored", true);
}

/// Always-on guard: every opt-in mutant anchor still occurs exactly once in the live
/// source, so the ignored qualification cannot silently rot into "mutant not applied".
#[test]
fn every_mutant_anchor_occurs_exactly_once_in_the_live_source() {
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/display_modes.rs"))
            .unwrap();
    for (label, anchor, mutant) in MUTANTS {
        assert_eq!(source.matches(anchor).count(), 1, "{label}: anchor drifted");
        assert_ne!(anchor, mutant, "{label}: mutant is a no-op");
    }
}
