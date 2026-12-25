// SPDX-License-Identifier: GPL-3.0-or-later
//! The Rust memory bound: mode choice, the exact systemd scope, the RLIMIT_AS fallback
//! launcher (executed for real), sizes and the command line.

use narwhal_source_tools::memory_bound::{
    describe, mode_from, parse, prefix_for, size_bytes, Mode, ADDRESS_SPACE_FACTOR,
};
use std::path::Path;
use std::process::Command;

const LAUNCHER: &str = env!("CARGO_BIN_EXE_narwhal-source-tools");

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn working_user_scope_is_preferred_and_its_absence_falls_back_to_rlimit() {
    assert_eq!(mode_from("", || true).unwrap(), Mode::Systemd);
    assert_eq!(mode_from("", || false).unwrap(), Mode::Rlimit);
}

#[test]
fn forced_modes_skip_the_probe_and_a_bad_value_is_refused() {
    assert_eq!(
        mode_from("systemd", || panic!("probed")).unwrap(),
        Mode::Systemd
    );
    assert_eq!(
        mode_from(" rlimit ", || panic!("probed")).unwrap(),
        Mode::Rlimit
    );
    let err = mode_from("none", || true).unwrap_err();
    assert!(
        err.contains("NARWHAL_MEMORY_BOUND") && err.contains("\"none\""),
        "{err}"
    );
}

#[test]
fn systemd_scope_is_the_established_command() {
    let argv = prefix_for(
        Mode::Systemd,
        Path::new("/unused"),
        "1024M",
        "0",
        &s(&["CPUWeight=1"]),
    )
    .unwrap();
    assert_eq!(
        argv,
        s(&[
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "-p",
            "MemoryMax=1024M",
            "-p",
            "MemorySwapMax=0",
            "-p",
            "CPUWeight=1",
            "--"
        ])
    );
}

#[test]
fn rlimit_prefix_is_the_launcher_and_keeps_only_the_working_directory() {
    let argv = prefix_for(
        Mode::Rlimit,
        Path::new("/bin/launcher"),
        "512M",
        "0",
        &s(&["CPUWeight=1", "WorkingDirectory=/tmp"]),
    )
    .unwrap();
    assert_eq!(
        argv,
        s(&[
            "/bin/launcher",
            "memory-bound",
            "--rlimit",
            "--max",
            "512M",
            "--cwd",
            "/tmp",
            "--"
        ])
    );
    assert!(prefix_for(Mode::Rlimit, Path::new("/x"), "lots", "0", &[]).is_err());
}

#[test]
fn notices_name_the_bound() {
    assert_eq!(
        describe(Mode::Systemd, "1024M").unwrap(),
        "memory bound: systemd user scope, MemoryMax=1024M"
    );
    let line = describe(Mode::Rlimit, "1024M").unwrap();
    assert!(
        line.contains("RLIMIT_AS=4096M") && line.contains("not resident"),
        "{line}"
    );
}

#[test]
fn sizes() {
    assert_eq!(size_bytes("1024").unwrap(), 1024);
    assert_eq!(size_bytes("2K").unwrap(), 2048);
    assert_eq!(size_bytes("1024M").unwrap(), 1 << 30);
    assert_eq!(size_bytes("3g").unwrap(), 3 << 30);
    assert_eq!(size_bytes("1T").unwrap(), 1 << 40);
    for bad in ["", "M", "1.5G", "-1M", "1MB", "lots"] {
        assert!(size_bytes(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn command_line_requires_a_size_and_a_command() {
    let a = parse(&s(&[
        "--max", "1G", "-p", "X=1", "--cwd", "/d", "--", "echo", "hi",
    ]))
    .unwrap();
    assert_eq!((a.max.as_str(), a.cwd.as_deref()), ("1G", Some("/d")));
    assert_eq!((a.properties, a.command), (s(&["X=1"]), s(&["echo", "hi"])));
    assert!(parse(&s(&["--", "true"])).is_err());
    assert!(parse(&s(&["--max", "1G", "--"])).is_err());
    assert!(parse(&s(&["--max", "huge", "--", "true"])).is_err());
}

fn bounded(max: &str, extra: &[&str], command: &[&str]) -> std::process::Output {
    let mut args = s(&["memory-bound", "--rlimit", "--max", max]);
    args.extend(s(extra));
    args.push("--".into());
    args.extend(s(command));
    Command::new(LAUNCHER).args(&args).output().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn forced_rlimit_child_sees_four_times_memory_max_in_its_working_directory() {
    let out = bounded("64M", &["--cwd", "/"], &["sh", "-c", "ulimit -v; pwd"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let kib = ADDRESS_SPACE_FACTOR * 64 * 1024;
    assert_eq!(text, format!("{kib}\n/\n"));
}

#[cfg(target_os = "linux")]
#[test]
fn the_cap_stops_a_runaway_child() {
    // 64 MiB x 4 = 256 MiB of address space; the child asks for 1 GiB.
    let out = bounded(
        "64M",
        &[],
        &[
            "sh",
            "-c",
            "exec dd if=/dev/zero of=/dev/null bs=1G count=1",
        ],
    );
    assert!(!out.status.success(), "{out:?}");
    let ok = bounded(
        "1G",
        &[],
        &[
            "sh",
            "-c",
            "exec dd if=/dev/zero of=/dev/null bs=64M count=1",
        ],
    );
    assert!(ok.status.success(), "{ok:?}");
}

#[test]
fn a_missing_command_fails_instead_of_running_unbounded() {
    let out = bounded("64M", &[], &["/nonexistent/narwhal-child"]);
    assert_eq!(out.status.code(), Some(127), "{out:?}");
}

// scripts/setup_dev_native.sh's real --blender preamble in a copied tree (ported from the
// deleted spike/test_memory_bound.py). scripts/source_tools.sh is a shim that runs this
// memory-bound launcher for real; the runtime interpreter stub fails the CPython version
// check that follows, so setup stops right after the memory-bound step and never builds.
#[cfg(target_os = "linux")]
fn setup_preamble(env: &[(&str, &str)]) -> std::process::Output {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!(
        "nw-setup-preamble-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/setup_dev_native.sh");
    let write = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write(
        "scripts/setup_dev_native.sh",
        &std::fs::read_to_string(source).unwrap(),
    );
    write(
        "scripts/source_tools.sh",
        &format!("#!/bin/sh\nexec \"{LAUNCHER}\" \"$@\"\n"),
    );
    write(
        "tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13",
        "#!/bin/sh\n[ \"$1\" = -c ] && exit 1\nexit 0\n",
    );
    // systemd-run as a container has it (STUB_SYSTEMD=fail: no user session) or as a
    // desktop has it (runs the command after its options).
    write(
        "bin/systemd-run",
        "#!/bin/sh\n[ \"$STUB_SYSTEMD\" = fail ] && { echo \"Failed to create bus connection\" >&2; exit 1; }\nwhile [ $# -gt 0 ]; do case $1 in -p) shift 2;; -*) shift;; *) break;; esac; done\nexec \"$@\"\n",
    );
    for tool in [
        "python3", "git", "curl", "cargo", "cmake", "make", "cc", "c++",
    ] {
        write(&format!("bin/{tool}"), "#!/bin/sh\nexit 0\n");
    }
    let mut cmd = Command::new(root.join("scripts/setup_dev_native.sh"));
    cmd.arg("--blender")
        .env_remove(narwhal_source_tools::memory_bound::MODE_ENV)
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.join("bin").display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("XDG_CACHE_HOME", root.join("cache"));
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    out
}

#[cfg(target_os = "linux")]
#[test]
fn without_a_user_session_setup_continues_under_rlimit() {
    let out = setup_preamble(&[("STUB_SYSTEMD", "fail")]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("memory bound: no systemd user session; RLIMIT_AS=4096M"),
        "{err}"
    );
    assert!(
        err.contains("not CPython 3.13.13"),
        "setup stopped early: {err}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn with_a_user_session_setup_names_the_scope() {
    let out = setup_preamble(&[]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("memory bound: systemd user scope, MemoryMax=1024M"),
        "{err}"
    );
    assert!(
        err.contains("not CPython 3.13.13"),
        "setup stopped early: {err}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn setup_stops_when_no_bound_can_be_chosen() {
    let out = setup_preamble(&[(narwhal_source_tools::memory_bound::MODE_ENV, "none")]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.contains("no memory bound is available for the native gates"),
        "{err}"
    );
    assert!(!err.contains("not CPython 3.13.13"), "{err}");
}
