//! Opt-in Rust mutation of the view cube's 3x3 cell classifier in a disposable
//! crate copy (#1097). Run:
//!
//! ```text
//! cargo +1.95.0 test --manifest-path native/ui_core/Cargo.toml \
//!     --test view_cube_cell_mutations -- --ignored --nocapture
//! ```
//!
//! The focused classifier test must be GREEN on the untouched copy, RED with a
//! real assertion failure when the `u` divisor is broken, and GREEN again once
//! the copy is restored. The working tree is never modified.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const CLASSIFIER: &str = "let cell_u = ((u.clamp(0.0, 1.0) * 3.0).floor() as u32).min(2);";
const MUTANT: &str = "let cell_u = ((u.clamp(0.0, 1.0) * 2.0).floor() as u32).min(2);";
const TEST: &str =
    "view_cube_tests::cell_classification_splits_each_face_into_a_three_by_three_grid";

fn copy(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        if entry.file_name() == "target" || ty.is_symlink() {
            continue;
        }
        let to = dest.join(entry.file_name());
        if ty.is_dir() {
            copy(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn run(root: &Path, label: &str, green: bool) {
    let mut cmd = Command::new("cargo");
    cmd.args(["test", "--offline", "--locked", "--manifest-path"])
        .arg(root.join("crate/Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .args(["-j", "1", "--lib", TEST, "--", "--exact", "--nocapture"]);
    // `timeout` exists in the Linux gate; some hosts lack coreutils timeout.
    let timed = Command::new("timeout")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let output = if timed {
        let mut wrapped = Command::new("timeout");
        wrapped.args(["-k", "5s", "90s"]);
        wrapped.arg(cmd.get_program());
        wrapped.args(cmd.get_args().map(|a| a.to_os_string()).collect::<Vec<_>>());
        wrapped.output().unwrap()
    } else {
        cmd.output().unwrap()
    };
    fs::write(
        root.join(format!("{label}.log")),
        [output.stdout.clone(), output.stderr.clone()].concat(),
    )
    .unwrap();
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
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
#[ignore = "bounded cell-classifier mutation qualification; creates only external scratch copies"]
fn cell_classifier_mutation_goes_red_and_restored_control_green() {
    let root: PathBuf = std::env::temp_dir().join(format!(
        "narwhal-view-cube-mutants-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    copy(Path::new(env!("CARGO_MANIFEST_DIR")), &root.join("crate"));
    println!("private mutation logs: {}", root.display());

    let source = root.join("crate/src/view_cube.rs");
    let original = fs::read_to_string(&source).unwrap();
    assert_eq!(original.matches(CLASSIFIER).count(), 1, "mutation anchor");

    run(&root, "control-before", true);
    fs::write(&source, original.replace(CLASSIFIER, MUTANT)).unwrap();
    run(&root, "cell-u-divisor-broken", false);
    fs::write(&source, &original).unwrap();
    run(&root, "control-restored", true);

    println!("RED then GREEN observed; cell classification is covered");
}
