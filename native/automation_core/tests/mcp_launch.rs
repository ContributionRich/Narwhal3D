// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end `narwhal-automation --mcp-launch`: the staged binary resolves the
//! native host next to it, hands it the inherited channel, waits for readiness and
//! starts the MCP server. The "host" here is a small shell stand-in that records
//! what it was given and plays the readiness handshake.
#![cfg(unix)]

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

fn runtime_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x86_64",
        other => panic!("mcp_launch test: unsupported platform {other:?}"),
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
    let key = runtime_key();
    let bin = std::fs::read(env!("CARGO_BIN_EXE_narwhal-automation")).unwrap();
    exe(
        &root.join(format!("artifacts/automation/{key}/narwhal-automation")),
        &bin,
    );
    exe(
        &root.join(format!("artifacts/narwhal_host/{key}/narwhal-host")),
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

fn launch_path(
    tmp: &Path,
    bin: &Path,
    version: Option<&str>,
    args: &[&str],
    stdin: &[u8],
    keep_open: Duration,
) -> Output {
    let mut command = Command::new(bin);
    command
        .arg("--mcp-launch")
        .args(args)
        .env("PYTHONPATH", "/evil")
        .env("TMPDIR", tmp)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(version) = version {
        command.env("NARWHAL3D_VERSION", version);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin).unwrap();
    std::thread::sleep(keep_open);
    drop(input);
    child.wait_with_output().unwrap()
}

fn launch(t: &Tree, args: &[&str], stdin: &[u8], keep_open: Duration) -> Output {
    let bin = t.0.join(format!(
        "artifacts/automation/{}/narwhal-automation",
        runtime_key()
    ));
    launch_path(&t.0, &bin, Some("9.9.9"), args, stdin, keep_open)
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
    assert!(has("NARWHAL3D_NO_WELCOME=1"), "{env}");
    assert!(env.lines().any(|l| l.starts_with("NARWHAL_AUTOMATION_FD=")));
    assert!(
        env.lines()
            .any(|l| l.starts_with("NARWHAL_AUTOMATION_LIFETIME_FD="))
    );
    #[cfg(target_os = "linux")]
    {
        let ld = env
            .lines()
            .find(|l| l.starts_with("LD_LIBRARY_PATH="))
            .unwrap();
        assert!(ld.ends_with("tools/occt-patched/lib"), "{ld}");
    }
    #[cfg(target_os = "macos")]
    assert!(
        !env.lines().any(|l| l.starts_with("LD_LIBRARY_PATH=")),
        "{env}"
    );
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

#[cfg(target_os = "macos")]
#[test]
fn macos_app_bundle_layout_resolves_its_contents_root() {
    let root = std::env::temp_dir().join(format!("nw-mcp-launch-bundle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let contents = root.join("Narwhal Test.app/Contents");
    let bin = contents.join("MacOS/narwhal-automation");
    exe(
        &bin,
        &std::fs::read(env!("CARGO_BIN_EXE_narwhal-automation")).unwrap(),
    );
    exe(&contents.join("MacOS/narwhal-host"), READY_HOST.as_bytes());
    let manifest = contents.join("Resources/packaging/release-manifest.json");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(
        &manifest,
        br#"{"identity":{"source_revision":"test","version":"0.5.0-bundle"}}"#,
    )
    .unwrap();
    let t = Tree(root);
    let out = launch_path(
        &t.0,
        &bin,
        None,
        &["--read-only"],
        b"",
        Duration::from_millis(1500),
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let env = std::fs::read_to_string(contents.join("host.env")).expect("bundle host was started");
    assert!(
        env.lines().any(|l| l == "NARWHAL3D_VERSION=0.5.0-bundle"),
        "{env}"
    );
    let resolved = std::fs::canonicalize(&contents).unwrap();
    let path = env
        .lines()
        .find_map(|l| l.strip_prefix("PATH="))
        .expect("host PATH");
    assert!(
        path.starts_with(&format!("{}/MacOS:", resolved.display())),
        "{path}"
    );
    let root_line = format!("NARWHAL_AUTOMATION_ROOT={}", resolved.display());
    assert!(env.lines().any(|l| l == root_line), "{env}");
    assert!(env.lines().any(|l| l == "NARWHAL3D_NO_WELCOME=1"), "{env}");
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
    let host = t.0.join(format!(
        "artifacts/narwhal_host/{}/narwhal-host",
        runtime_key()
    ));
    std::fs::remove_file(host).unwrap();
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
