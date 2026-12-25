// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end `narwhal-automation --mcp-launch`: the staged binary resolves the
//! native host next to it, hands it the inherited channel, waits for readiness and
//! starts the MCP server. The "host" here is a small shell stand-in that records
//! what it was given and plays the readiness handshake.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

struct Tree(PathBuf);
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn exe(path: &Path, body: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A staged tree: the real binary in artifacts/automation, a stand-in host.
fn tree(tag: &str, host: &str) -> Tree {
    let root = std::env::temp_dir().join(format!("nw-mcp-launch-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bin = std::fs::read(env!("CARGO_BIN_EXE_narwhal-automation")).unwrap();
    exe(
        &root.join("artifacts/automation/linux-x86_64/narwhal-automation"),
        &bin,
    );
    exe(
        &root.join("artifacts/narwhal_host/linux-x86_64/narwhal-host"),
        host.as_bytes(),
    );
    // A Blender tree beside it must never be started.
    exe(
        &root.join("tools/blender-patched/blender"),
        b"#!/bin/sh\ntouch \"$0.STARTED\"\n",
    );
    std::fs::create_dir_all(root.join("tools/occt-patched/lib")).unwrap();
    Tree(root)
}

fn launch(t: &Tree, args: &[&str], stdin: &[u8], keep_open: Duration) -> Output {
    let mut child = Command::new(t.0.join("artifacts/automation/linux-x86_64/narwhal-automation"))
        .arg("--mcp-launch")
        .args(args)
        .env("PYTHONPATH", "/evil")
        .env("NARWHAL3D_VERSION", "9.9.9")
        .env("TMPDIR", &t.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin).unwrap();
    std::thread::sleep(keep_open);
    drop(input);
    child.wait_with_output().unwrap()
}

const READY_HOST: &str = "#!/bin/sh\n\
env > \"$NARWHAL_AUTOMATION_ROOT/host.env\"\n\
echo \"$#\" > \"$NARWHAL_AUTOMATION_ROOT/host.argc\"\n\
printf 'narwhal-automation-ready-v1 %s\\n' \"$NARWHAL_AUTOMATION_SESSION\" >&\"$NARWHAL_AUTOMATION_FD\"\n\
sleep 3\n";

#[test]
fn launches_the_native_host_with_its_channel_and_starts_the_server() {
    let t = tree("ready", READY_HOST);
    let out = launch(&t, &["--read-only"], b"", Duration::from_millis(1500));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.starts_with("Read-only consent: this launches a NEW visible Narwhal app."));
    let env = std::fs::read_to_string(t.0.join("host.env")).expect("host was started");
    assert_eq!(
        std::fs::read_to_string(t.0.join("host.argc"))
            .unwrap()
            .trim(),
        "0"
    );
    assert!(!t.0.join("tools/blender-patched/blender.STARTED").exists());
    let has = |line: &str| env.lines().any(|l| l == line);
    assert!(
        has("NARWHAL_AUTOMATION_OPT_IN=new-app-read-only-v1"),
        "{env}"
    );
    assert!(has("NARWHAL3D_VERSION=9.9.9"));
    assert!(env.lines().any(|l| l.starts_with("NARWHAL_AUTOMATION_FD=")));
    assert!(
        env.lines()
            .any(|l| l.starts_with("NARWHAL_AUTOMATION_LIFETIME_FD="))
    );
    let ld = env
        .lines()
        .find(|l| l.starts_with("LD_LIBRARY_PATH="))
        .unwrap();
    assert!(ld.ends_with("tools/occt-patched/lib"), "{ld}");
    for gone in ["PYTHONPATH=", "BLENDER_USER_CONFIG=", "PYTHONNOUSERSITE="] {
        assert!(!env.lines().any(|l| l.starts_with(gone)), "{gone}");
    }
    // The app may still run: its private configuration is retained.
    let private = env
        .lines()
        .find_map(|l| l.strip_prefix("NARWHAL3D_SETTINGS_FILE="))
        .unwrap();
    assert!(Path::new(private).parent().unwrap().is_dir());
}

#[test]
fn modeling_selects_the_reviewed_opt_in() {
    let t = tree("modeling", READY_HOST);
    let out = launch(&t, &["--modeling"], b"", Duration::from_millis(1500));
    assert_eq!(out.status.code(), Some(0));
    let env = std::fs::read_to_string(t.0.join("host.env")).unwrap();
    assert!(
        env.lines()
            .any(|l| l == "NARWHAL_AUTOMATION_OPT_IN=new-app-reviewed-modeling-v1")
    );
}

#[test]
fn exited_host_and_bad_handshake_refuse_by_name() {
    // A helper keeps the lifetime socket open, so only the exit itself is seen.
    let t = tree("exit", "#!/bin/sh\nsleep 3 &\nexit 0\n");
    let out = launch(
        &t,
        &["--read-only", "--startup-timeout", "5"],
        b"",
        Duration::from_millis(800),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr.contains("narwhal automation: private application exited; read session closed"),
        "{stderr}"
    );

    let t = tree(
        "nonce",
        "#!/bin/sh\nprintf 'narwhal-automation-ready-v1 wrong\\n' >&\"$NARWHAL_AUTOMATION_FD\"\nsleep 2\n",
    );
    let out = launch(&t, &["--read-only"], b"", Duration::from_millis(800));
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("invalid application readiness handshake")
    );
}

#[test]
fn startup_timeout_and_missing_host() {
    let t = tree("slow", "#!/bin/sh\nsleep 4\n");
    let out = launch(
        &t,
        &["--read-only", "--startup-timeout", "1"],
        b"",
        Duration::from_millis(1800),
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("application readiness timed out"));

    let t = tree("none", "");
    std::fs::remove_file(t.0.join("artifacts/narwhal_host/linux-x86_64/narwhal-host")).unwrap();
    let out = launch(&t, &["--read-only"], b"", Duration::ZERO);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("required bundled executable missing"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("consent"),
        "no consent before a runtime resolves"
    );
    assert!(!t.0.join("tools/blender-patched/blender.STARTED").exists());
}

#[test]
fn usage_errors_exit_two() {
    let t = tree("usage", READY_HOST);
    let out = launch(&t, &[], b"", Duration::ZERO);
    assert_eq!(out.status.code(), Some(2));
    assert!(!t.0.join("host.env").exists());
}
