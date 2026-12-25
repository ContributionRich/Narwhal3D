// SPDX-License-Identifier: GPL-3.0-or-later
//! `verify_brep_writer HELPER` / `verify_brep_writer --self-check`: functionally verify a
//! Narwhal ONBREP 1 helper executable (scripts/build_brep_writer_source.sh runs it on every
//! build). The helper must answer `--version` with the protocol line, write a unit box that
//! openNURBS (this crate's document layer) reads back as a valid, solid, six-faced brep, and
//! refuse each malformed description cleanly: exit 2, nothing on stdout, a `brep_writer:`
//! message. A crash or any other exit never counts as a refusal.
use narwhal_host_document::{geometry_facts, testing::geometry_invalid_reason};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const PROTOCOL: &str = "brep_writer ONBREP 1";
const MAX_BOX_ARCHIVE: usize = 16 * 1024 * 1024;
const MALFORMED: [&[u8]; 4] = [
    b"ONBREP 1 tol nan",
    b"ONBREP 1 tol 0 vertices 100001",
    b"ONBREP 1 tol 0 vertices 0 edges 0 faces 0 trailing",
    b"ONBREP 1 tol 0 vertices 1 0 0 0 edges 1 0 2",
];

/// Only the helper's documented clean refusal counts; crashes never do.
fn malformed_refused(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> bool {
    code == Some(2) && stdout.is_empty() && stderr.starts_with(b"brep_writer:")
}

fn run(helper: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Output, String> {
    let mut child = Command::new(helper)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot execute helper: {e}"))?;
    if let Some(data) = input {
        let mut stdin = child.stdin.take().unwrap();
        // A helper that refuses early may close stdin; that is its answer, not an error.
        let _ = stdin.write_all(data);
    }
    child
        .wait_with_output()
        .map_err(|e| format!("cannot execute helper: {e}"))
}

fn verify(helper: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(helper)
        .map_err(|_| format!("missing helper: {}", helper.display()))?;
    if !meta.is_file() {
        return Err(format!("missing or unsafe helper: {}", helper.display()));
    }
    let version = run(helper, &["--version"], None)?;
    let text = String::from_utf8_lossy(&version.stdout).trim().to_owned();
    if !version.status.success() || !text.starts_with(&format!("{PROTOCOL} opennurbs ")) {
        return Err(format!("unexpected protocol response: {text:?}"));
    }
    let boxed = run(helper, &["box"], None)?;
    if !boxed.status.success() {
        return Err(format!(
            "unit-box self-test failed: {}",
            String::from_utf8_lossy(&boxed.stderr)
        ));
    }
    let size = boxed.stdout.len();
    if !(100..=MAX_BOX_ARCHIVE).contains(&size) {
        return Err(format!("unit-box archive has unsafe size {size}"));
    }
    let (_, faces, solid) = geometry_facts(&boxed.stdout)
        .map_err(|e| format!("unit-box archive does not decode as a brep: {e}"))?;
    let invalid = geometry_invalid_reason(&boxed.stdout).map_err(|e| e.to_string())?;
    if invalid.is_some() || !solid || faces != 6 {
        return Err(format!(
            "unit-box BRep is not valid/solid/six-faced: valid={}, solid={solid}, faces={faces}{}",
            invalid.is_none(),
            invalid.map(|r| format!(" ({r})")).unwrap_or_default()
        ));
    }
    for payload in MALFORMED {
        let out = run(helper, &[], Some(payload))?;
        if !malformed_refused(out.status.code(), &out.stdout, &out.stderr) {
            return Err(format!(
                "helper did not cleanly refuse malformed input (exit={:?}, stdout={}, stderr={:?}): {:?}",
                out.status.code(),
                out.stdout.len(),
                String::from_utf8_lossy(&out.stderr[..out.stderr.len().min(120)]),
                String::from_utf8_lossy(payload)
            ));
        }
    }
    Ok(format!(
        "verified {PROTOCOL}: valid solid 6-face box, {size} bytes; {} malformed inputs refused",
        MALFORMED.len()
    ))
}

fn self_check() -> Result<String, String> {
    let clean = malformed_refused(Some(2), b"", b"brep_writer: refused\n");
    let crash = malformed_refused(None, b"", b"");
    let wrong = malformed_refused(Some(1), b"", b"brep_writer: refused\n");
    let noisy = malformed_refused(Some(2), b"archive", b"brep_writer: refused\n");
    if !clean || crash || wrong || noisy {
        return Err("malformed-input exit classification is unsafe".into());
    }
    Ok("verify_brep_writer self-check: OK".into())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [flag] if flag == "--self-check" => self_check(),
        [helper] if !helper.starts_with('-') => {
            let path = std::path::absolute(helper).unwrap_or_else(|_| helper.into());
            verify(&path)
        }
        _ => {
            eprintln!("usage: verify_brep_writer HELPER | --self-check");
            std::process::exit(2);
        }
    };
    match result {
        Ok(line) => println!("{line}"),
        Err(e) => {
            eprintln!("BRep writer verification failed: {e}");
            std::process::exit(1);
        }
    }
}
