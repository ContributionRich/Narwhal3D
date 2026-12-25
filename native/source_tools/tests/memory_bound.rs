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
