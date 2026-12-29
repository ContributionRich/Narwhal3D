//! Opt-in Rust mutations of the axis orientation gizmo's depth sort and
//! axis-to-view mapping in a disposable crate copy (#1307). Run:
//!
//! ```text
//! cargo +1.95.0 test --manifest-path native/ui_core/Cargo.toml \
//!     --test view_gizmo_mutations -- --ignored --nocapture
//! ```
//!
//! Each focused test must be GREEN on the untouched copy, RED with a real
//! assertion failure when its behaviour is broken, and GREEN again once the
//! copy is restored. The working tree is never modified.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const DEPTH_SORT: &str = "        a.depth\n            .total_cmp(&b.depth)";
const DEPTH_SORT_MUTANT: &str = "        b.depth\n            .total_cmp(&a.depth)";
const DEPTH_TEST: &str = "view_gizmo_tests::identity_camera_projection_orders_endpoints_by_depth";

const AXIS_TO_VIEW: &str = "    quat_look_from(target.vector())";
const AXIS_TO_VIEW_MUTANT: &str = "    quat_look_from(target.opposite().vector())";
const AXIS_TEST: &str =
    "view_gizmo_tests::target_quat_returns_six_axis_views_and_flips_aligned_axis";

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

fn run(root: &Path, label: &str, test: &str, green: bool) {
    let mut cmd = Command::new("cargo");
    cmd.args(["test", "--offline", "--locked", "--manifest-path"])
        .arg(root.join("crate/Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .args(["-j", "1", "--lib", test, "--", "--exact", "--nocapture"]);
    // `timeout` exists in the Linux gate; some hosts lack coreutils timeout.
    let timed = Command::new("timeout")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let output = if timed {
        let mut wrapped = Command::new("timeout");
        wrapped.args(["-k", "5s", "180s"]);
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
#[ignore = "bounded depth-sort/axis-view mutation qualification; creates only external scratch copies"]
fn depth_sort_and_axis_view_mutations_go_red_and_restored_controls_green() {
    let root: PathBuf = std::env::temp_dir().join(format!(
        "narwhal-view-gizmo-mutants-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    copy(Path::new(env!("CARGO_MANIFEST_DIR")), &root.join("crate"));
    println!("private mutation logs: {}", root.display());

    let source = root.join("crate/src/view_gizmo.rs");
    let original = fs::read_to_string(&source).unwrap();
    assert_eq!(original.matches(DEPTH_SORT).count(), 1, "depth anchor");
    assert_eq!(
        original.matches(AXIS_TO_VIEW).count(),
        1,
        "axis-view anchor"
    );

    run(&root, "control-before-depth", DEPTH_TEST, true);
    fs::write(&source, original.replace(DEPTH_SORT, DEPTH_SORT_MUTANT)).unwrap();
    run(&root, "depth-order-broken", DEPTH_TEST, false);
    fs::write(&source, &original).unwrap();
    run(&root, "control-restored-depth", DEPTH_TEST, true);

    run(&root, "control-before-axis", AXIS_TEST, true);
    fs::write(&source, original.replace(AXIS_TO_VIEW, AXIS_TO_VIEW_MUTANT)).unwrap();
    run(&root, "axis-view-mapping-broken", AXIS_TEST, false);
    fs::write(&source, &original).unwrap();
    run(&root, "control-restored-axis", AXIS_TEST, true);

    println!("RED then GREEN observed; depth ordering and axis mapping are covered");
}
