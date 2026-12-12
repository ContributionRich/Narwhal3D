//! Subprocess contract for the compiled launch-policy helper used by both
//! launcher paths in `scripts/narwhal_mcp.py`. Direct `McpStaticLogs` unit
//! tests pin the in-process filter; this test pins the real binary boundary.

use std::io::Write;
use std::process::{Command, Stdio};

const SAFE: &str = "narwhal automation: initialization_failed";

fn run_helper(input: &[u8]) -> (i32, Vec<u8>, Vec<u8>) {
    let mut child = Command::new(env!(
        "CARGO_BIN_EXE_narwhal-automation-launch-policy"
    ))
    .arg("mcp-static-logs")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn launch-policy helper");
    child
        .stdin
        .take()
        .expect("helper stdin")
        .write_all(input)
        .expect("write helper stdin");
    let out = child.wait_with_output().expect("wait helper");
    (
        out.status.code().unwrap_or(-1),
        out.stdout,
        out.stderr,
    )
}

#[test]
fn static_logs_cli_emits_exact_safe_line_once() {
    // Issue fixture: private payload, an oversized 10000-byte line, a
    // safe-line-plus-suffix line (must not emit), then the safe line split
    // after byte ten and the full safe line repeated (must emit once).
    let mut input = Vec::new();
    input.extend_from_slice(b"API_KEY=private\n");
    input.extend_from_slice(&[b'x'; 10000]);
    input.push(b'\n');
    input.extend_from_slice(format!("{SAFE} with private payload\n").as_bytes());
    // Safe line split after byte ten (completed by its suffix), then repeated.
    input.extend_from_slice(&SAFE.as_bytes()[..10]);
    input.extend_from_slice(&SAFE.as_bytes()[10..]);
    input.extend_from_slice(b"\n");
    input.extend_from_slice(format!("{SAFE}\n").as_bytes());

    let (code, stdout, stderr) = run_helper(&input);
    assert_eq!(code, 0);
    assert_eq!(stdout, format!("{SAFE}\n").as_bytes());
    assert!(stderr.is_empty(), "helper must not echo payloads: {stderr:?}");
}

#[test]
fn static_logs_cli_rejects_unknown_command() {
    let out = Command::new(env!(
        "CARGO_BIN_EXE_narwhal-automation-launch-policy"
    ))
    .arg("bogus")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .output()
    .expect("run helper with bogus command");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}
