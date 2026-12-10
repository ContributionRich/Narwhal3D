use std::{
    fs::{self, OpenOptions},
    path::Path,
    process::{Command, Stdio},
};
fn cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_automation-test-driver"))
        .args(args)
        .output()
        .unwrap()
}
#[test]
fn invalid_cli_and_inside_targets() {
    for args in [
        vec![],
        vec!["--suite", "missing"],
        vec!["--suite", "plan", "--test", "v4_"],
        vec!["--wat"],
        vec!["--suite", "v7", "--fixture-only"],
        vec!["--suite", "v8", "--legacy-library", "/missing"],
    ] {
        assert!(!cli(&args).status.success());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let target = root.join("native/automation_test_driver/never-create");
    let o = cli(&[
        "--suite",
        "box",
        "--target-dir",
        target.to_str().unwrap(),
        "--python",
        "/does/not/exist",
    ]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("outside repository"));
    assert!(!target.exists());
}
fn driver(args: &[&str], wait: &str) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_automation-test-driver"))
        .args(args)
        .env("NARWHAL_HEAVY_LOCK_WAIT_SECONDS", wait)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
// One test owns every use of the host lock: parallel test threads must not race on it.
#[test]
fn shared_flock_compatibility() {
    let heavy = automation_test_driver::lock_path("narwhal3d-heavy-build.lock");
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&heavy)
        .unwrap();
    lock.try_lock()
        .expect("run test only when heavy build lane is idle");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let python = root.join("tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13");
    let flock = |mode: &str| {
        // Actual fcntl.flock, not a second Rust lock implementation.
        Command::new(&python)
            .args([
                "-B",
                "-c",
                &format!(
                    "import fcntl; f=open({:?},'a'); fcntl.flock(f,fcntl.{mode}|fcntl.LOCK_NB)",
                    heavy.to_str().unwrap()
                ),
            ])
            .output()
            .unwrap()
    };
    let output = flock("LOCK_EX");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("BlockingIOError"));
    let output = flock("LOCK_SH");
    assert!(!output.status.success(), "shared admitted beside exclusive");
    let target = std::env::temp_dir().join(format!("ai-driver-lock-{}", std::process::id()));
    let args = [
        "--suite",
        "box",
        "--target-dir",
        target.to_str().unwrap(),
        "--python",
        python.to_str().unwrap(),
        "--mutation-filter",
        "no-such-mutation",
    ];
    // Busy past its bound: refuses before creating anything.
    let o = driver(&args, "0").wait_with_output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("held exclusively"));
    assert!(!target.exists());
    for bad in ["1801", "-1", "x"] {
        let o = driver(&args, bad).wait_with_output().unwrap();
        assert!(String::from_utf8_lossy(&o.stderr).contains("must be 0..=1800"));
        assert!(!target.exists());
    }
    // Within its bound: waits for the exclusive holder, then proceeds (the empty filter
    // stops it after admission and before any build).
    let started = std::time::Instant::now();
    let child = driver(&args, "120");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(!target.exists(), "driver ran beside an exclusive holder");
    drop(lock);
    let o = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("waiting up to 120s"), "{stderr}");
    assert!(stderr.contains("no matching mutations"), "{stderr}");
    assert!(started.elapsed().as_millis() >= 1500);
    assert!(target.exists());
    fs::remove_dir_all(&target).unwrap();
    // Shared holders admit it at once, and it never takes the lock exclusively.
    let shared = OpenOptions::new().append(true).open(&heavy).unwrap();
    shared.try_lock_shared().unwrap();
    let o = driver(&args, "0").wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("no matching mutations"), "{stderr}");
    assert!(!stderr.contains("waiting"), "{stderr}");
    fs::remove_dir_all(&target).unwrap();
    drop(shared);
    let output = flock("LOCK_EX");
    assert!(output.status.success());
}
#[test]
fn symlink_escaped_nonexistent_target() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let outside = std::env::temp_dir().join(format!("ai-path-{}", std::process::id()));
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&root, outside.join("link")).unwrap();
    let t = outside.join("link/nonexistent/../still-inside");
    assert!(automation_test_driver::external(&root, &t).is_err());
    fs::remove_dir_all(outside).unwrap();
}

#[test]
fn scope_properties_and_hard_kill() {
    use std::time::{Duration, Instant};
    let unit = format!("narwhal-driver-containment-{}", std::process::id());
    let mut args = automation_test_driver::scope_args(1024, true, &unit).unwrap();
    for a in &mut args {
        if a == "170s" {
            *a = "1s".into();
        }
        if a == "RuntimeMaxSec=175s" {
            *a = "RuntimeMaxSec=5s".into();
        }
    }
    let started = Instant::now();
    let output = Command::new("systemd-run")
        .args(args)
        .args(["sh", "-c", "trap '' TERM; sleep 60 & wait"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(started.elapsed() < Duration::from_secs(10));
    let active = Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", &format!("{unit}.scope")])
        .status()
        .unwrap();
    assert!(
        !active.success(),
        "timeout left descendants in active scope"
    );
}
