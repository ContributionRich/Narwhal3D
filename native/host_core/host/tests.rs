//! Standalone shim + real Rust ABI witness, not Blender-host qualification.
//! rustc --edition 2024 --test native/host_core/host/tests.rs -o /tmp/host-tests
//! /tmp/host-tests
use std::{fs, path::PathBuf, process::Command};
#[test]
fn cpp_shim_real_rust_abi() {
    let host = PathBuf::from(file!())
        .canonicalize()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let scratch = std::env::temp_dir().join(format!("host-core-witness-{}", std::process::id()));
    fs::create_dir_all(&scratch).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(scratch.clone());
    fs::copy(
        host.join("../include/host_core.h"),
        scratch.join("narwhal_host_core_abi.h"),
    )
    .unwrap();
    let archive = scratch.join("libhost.a");
    assert!(
        Command::new("rustc")
            .args([
                "--edition=2021",
                "--crate-type=staticlib",
                "--crate-name=narwhal_host_core"
            ])
            .arg(host.join("../src/lib.rs"))
            .arg("-o")
            .arg(&archive)
            .status()
            .unwrap()
            .success()
    );
    let executable = scratch.join("witness");
    assert!(
        Command::new("c++")
            .args([
                "-std=c++17",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fexceptions",
                "-DNARWHAL_HOST_CORE_TESTING"
            ])
            .arg("-I")
            .arg(&host)
            .arg("-I")
            .arg(host.join("test_support"))
            .arg("-I")
            .arg(&scratch)
            .arg(host.join("wm_narwhal_host_core.cc"))
            .arg(host.join("test_support/witness.cc"))
            .arg(&archive)
            .args([
                "-Wl,--wrap=nh_task_poll",
                "-Wl,--wrap=nh_task_release",
                "-Wl,--wrap=nh_callback_register",
                "-Wl,--wrap=nh_tasks_close",
                "-Wl,--wrap=nh_session_destroy",
                "-lpthread",
                "-ldl",
                "-lm",
                "-o"
            ])
            .arg(&executable)
            .status()
            .unwrap()
            .success()
    );
    let contention = Command::new(&executable)
        .arg("contention")
        .output()
        .unwrap();
    assert!(
        contention.status.success(),
        "{}",
        String::from_utf8_lossy(&contention.stderr)
    );
    for mode in ["close_retry", "destroy_retry"] {
        let retry = Command::new(&executable).arg(mode).output().unwrap();
        assert!(
            retry.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&retry.stderr)
        );
    }
    let redraw = Command::new(&executable).arg("redraw").output().unwrap();
    assert!(
        redraw.status.success(),
        "{}",
        String::from_utf8_lossy(&redraw.stderr)
    );
    let lifetime = Command::new(&executable).arg("lifetime").output().unwrap();
    let lifetime_markers = String::from_utf8(lifetime.stderr).unwrap();
    assert!(lifetime.status.success(), "{lifetime_markers}");
    assert_eq!(
        lifetime_markers.matches("\"phase\":\"invalidate\"").count(),
        3,
        "{lifetime_markers}"
    );
    assert!(
        lifetime_markers.contains("\"phase\":\"invalidate_refused\",\"status\":5"),
        "{lifetime_markers}"
    );
    let stress = Command::new(&executable).arg("stress").output().unwrap();
    assert!(stress.status.success());
    let bounded = String::from_utf8(stress.stderr).unwrap();
    assert_eq!(bounded.lines().count(), 16, "{bounded}");
    assert!(
        bounded.lines().last().unwrap().contains("teardown"),
        "{bounded}"
    );
    let disabled = Command::new(&executable).output().unwrap();
    assert!(disabled.status.success());
    assert!(disabled.stderr.is_empty());
    let enabled = Command::new(&executable).arg("enabled").output().unwrap();
    assert!(enabled.status.success());
    let stderr = String::from_utf8(enabled.stderr).unwrap();
    assert_eq!(stderr.matches("\"phase\":\"init\"").count(), 1, "{stderr}");
    assert_eq!(stderr.matches("\"phase\":\"event\"").count(), 3, "{stderr}");
    assert!(
        stderr.contains("\"phase\":\"task_event\",\"status\":0"),
        "{stderr}"
    );
    assert!(
        stderr.contains("\"phase\":\"queue_closed\",\"status\":0,\"value\":4"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("\"phase\":\"invalidate\"").count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("\"phase\":\"teardown\"").count(),
        1,
        "{stderr}"
    );
    assert!(
        !stderr.contains("\"status\":1") && !stderr.contains("error"),
        "{stderr}"
    );
}
