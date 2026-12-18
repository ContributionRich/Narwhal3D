//! Standalone shim + real Rust ABI witness, not Blender-host qualification.
//! rustc --edition 2024 --test native/host_core/host/tests.rs -o /tmp/host-tests
//! /tmp/host-tests
use std::{fs, path::PathBuf, process::Command};
const SESSION_PREFIX: &str = "NARWHAL_HOST_CORE_SESSION ";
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
    // A3: activation mode is decided by the shim, observable without the probe flag.
    let default = Command::new(&executable).arg("default").output().unwrap();
    let default_log = String::from_utf8(default.stderr).unwrap();
    assert!(default.status.success(), "{default_log}");
    assert_eq!(
        default_log,
        format!(
            "{SESSION_PREFIX}{{\"schema\":1,\"mode\":\"default\",\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}}\n"
        ),
        "default session must start without NARWHAL_HOST_CORE_PILOT and stay otherwise silent"
    );
    let service = Command::new(&executable).arg("service").output().unwrap();
    let service_log = String::from_utf8(service.stderr).unwrap();
    assert!(service.status.success(), "{service_log}");
    assert!(service_log.contains("\"phase\":\"service_register\""), "{service_log}");
    assert!(service_log.contains("service ticks 4 other"), "{service_log}");
    let hooks = Command::new(&executable).arg("hooks").output().unwrap();
    let hooks_log = String::from_utf8(hooks.stderr).unwrap();
    assert!(hooks.status.success(), "{hooks_log}");
    assert!(hooks_log.contains("hooks ok timer 3"), "{hooks_log}");
    let input_reg = Command::new(&executable).arg("input_reg").output().unwrap();
    let input_reg_log = String::from_utf8(input_reg.stderr).unwrap();
    assert!(input_reg.status.success(), "{input_reg_log}");
    assert!(input_reg_log.contains("input_reg calls "), "{input_reg_log}");
    assert_eq!(
        input_reg_log.matches("\"mode\":\"default\"").count(),
        1,
        "{input_reg_log}"
    );
    let input = Command::new(&executable).arg("input").output().unwrap();
    let input_log = String::from_utf8(input.stderr).unwrap();
    assert!(input.status.success(), "{input_log}");
    input_contract(&input_log);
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
    let primary_close = Command::new(&executable)
        .arg("primary_close")
        .output()
        .unwrap();
    let primary_log = String::from_utf8(primary_close.stderr).unwrap();
    assert!(primary_close.status.success(), "{primary_log}");
    let cancelled_pos = primary_log
        .find("\"phase\":\"queue_cancelled\",\"status\":0,\"value\":4")
        .expect(&primary_log);
    let invalidate_pos = primary_log
        .find("\"phase\":\"invalidate\",\"status\":0")
        .expect(&primary_log);
    let teardown_pos = primary_log
        .find("\"phase\":\"teardown\",\"status\":0")
        .expect(&primary_log);
    assert!(
        cancelled_pos < invalidate_pos && invalidate_pos < teardown_pos,
        "primary-window close must cancel queued tasks before teardown: {primary_log}"
    );
    assert!(
        !primary_log.contains("error"),
        "unexpected error marker during primary_close: {primary_log}"
    );
    let stress = Command::new(&executable).arg("stress").output().unwrap();
    assert!(stress.status.success());
    let bounded = String::from_utf8(stress.stderr).unwrap();
    // The one session line is outside the probe's 16-marker budget.
    assert_eq!(
        bounded
            .lines()
            .filter(|l| l.starts_with("NARWHAL_HOST_CORE "))
            .count(),
        16,
        "{bounded}"
    );
    assert_eq!(bounded.lines().count(), 17, "{bounded}");
    assert!(
        bounded.lines().last().unwrap().contains("teardown"),
        "{bounded}"
    );
    assert_eq!(
        service_log.matches("\"mode\":\"default\"").count(),
        1,
        "{service_log}"
    );
    let disabled = Command::new(&executable).output().unwrap();
    assert!(disabled.status.success());
    // No flag: the default session starts and nothing but its activation line is logged.
    assert_eq!(String::from_utf8(disabled.stderr).unwrap(), default_log);
    let enabled = Command::new(&executable).arg("enabled").output().unwrap();
    assert!(enabled.status.success());
    let stderr = String::from_utf8(enabled.stderr).unwrap();
    assert_eq!(
        stderr
            .lines()
            .filter(|l| l.starts_with(SESSION_PREFIX))
            .collect::<Vec<_>>(),
        [format!(
            "{SESSION_PREFIX}{{\"schema\":1,\"mode\":\"pilot\",\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}}"
        )],
        "{stderr}"
    );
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

/// Exact native marker sequence for the witness input case (see witness.cc input_case).
fn input_contract(log: &str) {
    let (disabled, enabled) = log.split_once("WITNESS input-disabled-end\n").expect(log);
    assert!(!disabled.contains("NARWHAL_HOST_CORE_INPUT"), "{log}");
    let lines: Vec<&str> = enabled
        .lines()
        .filter(|l| l.starts_with("NARWHAL_HOST_CORE_INPUT "))
        .collect();
    let field = |line: &str, name: &str| -> String {
        let key = format!("\"{name}\":");
        let rest = &line[line.find(&key).unwrap_or_else(|| panic!("{name}: {line}")) + key.len()..];
        rest.split([',', '}'])
            .next()
            .unwrap()
            .trim_matches('"')
            .to_string()
    };
    let summary: Vec<String> = lines
        .iter()
        .map(|l| {
            format!(
                "{} s{} k{} v{} c{} h{} m{} f{} t{} x{} y{}",
                field(l, "phase"),
                field(l, "status"),
                field(l, "kind"),
                field(l, "value"),
                field(l, "code"),
                field(l, "host_code"),
                field(l, "modifiers"),
                field(l, "flags"),
                field(l, "text"),
                field(l, "x"),
                field(l, "y"),
            )
        })
        .collect();
    let expected = [
        "input s0 k5 v1 c0 h0 m0 f1 t x40 y50",
        "input s0 k3 v0 c0 h4 m0 f1 t x40 y50",
        "input s0 k1 v1 c65 h97 m3 f1 tc3a9 x40 y50",
        "input s0 k1 v1 c295 h323 m0 f1 t x40 y50",
        "input s0 k1 v1 c294 h322 m0 f1 t x40 y50",
        "input_capture s0 k1 v1 c294 h322 m0 f0 t x40 y50",
        "input_consumed s0 k1 v1 c295 h323 m0 f3 t x40 y50",
        "input s0 k1 v1 c294 h322 m0 f1 t x40 y50",
        "input_release s0 k1 v1 c294 h322 m0 f0 t x40 y50",
        "input s0 k1 v1 c295 h323 m0 f1 t x40 y50",
        "input s0 k1 v1 c257 h220 m0 f1 t x40 y50",
        "input s0 k1 v3 c66 h98 m0 f1 t62 x40 y50",
        "input s0 k1 v1 c0 h222 m0 f1 t x40 y50",
        "input s0 k2 v4 c3 h3 m28 f1 t x40 y50",
        "input s0 k4 v1 c2 h11 m0 f1 t x40 y50",
        "input_error s1 k1 v1 c65 h97 m0 f0 tc328 x40 y50",
        "input_unscoped s4 k0 v0 c0 h0 m0 f0 t x0 y0",
        "input s0 k1 v1 c294 h322 m0 f1 t x40 y50",
        "input_capture s0 k1 v1 c294 h322 m0 f0 t x40 y50",
        "input_consumed s0 k1 v1 c295 h323 m0 f3 t x40 y50",
        "input s0 k5 v1 c0 h0 m0 f1 t x40 y50",
        "input s0 k1 v1 c295 h323 m0 f1 t x40 y50",
        "input s0 k5 v2 c0 h0 m0 f0 t x40 y50",
        "input s0 k3 v0 c0 h4 m0 f0 t x40 y50",
    ];
    assert_eq!(summary, expected, "{log}");
}
