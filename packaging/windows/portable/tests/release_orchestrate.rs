//! Host tests of the portable release orchestration (`release-orchestrate`), driven through
//! the compiled executable. Replaces scripts/test_release_packages.py; these do not claim
//! target-GUI acceptance.
#![cfg(unix)]

use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU32, Ordering},
};

const EXE: &str = env!("CARGO_BIN_EXE_narwhal-portable-payload");
const MANIFEST: &[u8] = b"level='asInvoker' >true</longPathAware>";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn icon() -> PathBuf {
    root().join("packaging/windows/narwhal3d.ico")
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nw-release-orchestrate-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&dyn AsRef<std::ffi::OsStr>], env: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(EXE);
    command.current_dir(root());
    for arg in args {
        command.arg(arg);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stub_bytes(manifest: bool, icons: bool) -> Vec<u8> {
    let mut bytes = b"MZ".to_vec();
    for unit in "0.4.8".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    if manifest {
        bytes.extend_from_slice(MANIFEST);
    }
    if icons {
        bytes.extend(fs::read(icon()).unwrap());
    }
    bytes
}

fn script(path: &Path, body: &str) -> PathBuf {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(perms.mode() | 0o110);
    fs::set_permissions(path, perms).unwrap();
    path.to_owned()
}

/// A packer that records each call; `--extract-for-verification <exe> <dest>` writes a
/// file and reports the identity, `--pack <dir> <stub> <out>` copies its input.
fn recording_fixture(dir: &Path, extract_fails: bool) -> (PathBuf, PathBuf, PathBuf) {
    let log = dir.join("events.log");
    fs::write(&log, "").unwrap();
    let fail = if extract_fails {
        "echo 'recording packer extraction refused' >&2; exit 3"
    } else {
        ":"
    };
    let packer = script(
        &dir.join("recording_packer.sh"),
        &format!(
            "LOG='{log}'\n\
             case \"$1\" in\n\
             --extract-for-verification)\n  echo extract >> \"$LOG\"\n  {fail}\n  \
               mkdir -p \"$3\"; printf extracted > \"$3/extracted.txt\"\n  \
               printf '{{\"version\": \"0.4.8\", \"source_revision\": \"{src}\"}}\\n'\n  ;;\n\
             --pack)\n  echo pack >> \"$LOG\"\n  cat \"$2\" > \"$4\"\n  ;;\n\
             *) echo unknown >> \"$LOG\"; exit 3 ;;\n\
             esac\n",
            log = log.display(),
            src = "a".repeat(40),
        ),
    );
    let verifier = script(
        &dir.join("recording_verifier.sh"),
        &format!("echo \"verify $*\" >> '{}'\n", log.display()),
    );
    (log, packer, verifier)
}

fn events(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn sha256(path: &Path) -> String {
    Sha256::digest(fs::read(path).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn windows_stub_requires_current_version_and_every_icon() {
    let scratch = Scratch::new();
    let stub = scratch.0.join("stub.exe");
    let icon = icon();
    let validate = |version: &str| {
        run(
            &[
                &"release-orchestrate",
                &"validate-stub",
                &stub,
                &version,
                &icon,
            ],
            &[],
        )
    };
    fs::write(&stub, stub_bytes(true, true)).unwrap();
    let ok = validate("0.4.8");
    assert!(ok.status.success(), "{}", stderr(&ok));
    let wrong = validate("0.4.9");
    assert!(!wrong.status.success());
    assert!(stderr(&wrong).contains("lacks the expected native version resource"));
    fs::write(&stub, stub_bytes(true, false)).unwrap();
    let no_icons = validate("0.4.8");
    assert!(!no_icons.status.success());
    assert!(stderr(&no_icons).contains("stale or missing native icon resources"));
    fs::write(&stub, stub_bytes(false, true)).unwrap();
    let no_manifest = validate("0.4.8");
    assert!(!no_manifest.status.success());
    assert!(stderr(&no_manifest).contains("non-elevated long-path application manifest"));
}

#[test]
fn exe_verification_checks_extracted_identity_and_package() {
    let scratch = Scratch::new();
    let exe = scratch.0.join("Narwhal_3D-0.4.8-Windows-x86_64.exe");
    fs::write(&exe, stub_bytes(true, true)).unwrap();
    let (log, packer, verifier) = recording_fixture(&scratch.0, false);
    let env = [("NARWHAL3D_VERIFY_WINDOWS_RELEASE", verifier.as_path())];
    let (a, b, icon) = ("a".repeat(40), "b".repeat(40), icon());
    let ok = run(
        &[
            &"release-orchestrate",
            &"--verify-existing",
            &exe,
            &packer,
            &"0.4.8",
            &a,
            &icon,
        ],
        &env,
    );
    assert!(ok.status.success(), "{}", stderr(&ok));
    assert!(String::from_utf8_lossy(&ok.stdout)
        .contains("Extracted portable EXE passed the Windows package gates."));
    let seen = events(&log);
    assert_eq!(seen[0], "extract");
    assert!(seen[1].starts_with("verify "), "{seen:?}");
    assert!(seen[1].contains("--expected-version 0.4.8"));
    assert!(seen[1].contains(&format!("--expected-source-revision {a}")));
    let wrong = run(
        &[
            &"release-orchestrate",
            &"--verify-existing",
            &exe,
            &packer,
            &"0.4.8",
            &b,
            &icon,
        ],
        &env,
    );
    assert!(!wrong.status.success());
    assert!(stderr(&wrong).contains("portable EXE identity differs from the requested release"));
    let seen = events(&log);
    assert_eq!(seen.iter().filter(|e| *e == "extract").count(), 2);
    assert_eq!(seen.iter().filter(|e| e.starts_with("verify ")).count(), 1);
}

fn assemble_fixture(scratch: &Scratch) -> (PathBuf, PathBuf, PathBuf) {
    let package = scratch.0.join("package");
    fs::create_dir(&package).unwrap();
    let stub = scratch.0.join("stub.exe");
    fs::write(&stub, stub_bytes(true, true)).unwrap();
    (
        package,
        stub,
        scratch.0.join("Narwhal_3D-0.4.8-Windows-x86_64.exe"),
    )
}

fn sidecar(output: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", output.display()))
}

#[test]
fn windows_assemble_extracts_before_publishing_receipt() {
    let scratch = Scratch::new();
    let (package, stub, output) = assemble_fixture(&scratch);
    let (log, packer, verifier) = recording_fixture(&scratch.0, false);
    let env = [("NARWHAL3D_VERIFY_WINDOWS_RELEASE", verifier.as_path())];
    let (a, icon) = ("a".repeat(40), icon());
    let done = run(
        &[
            &"release-orchestrate",
            &"assemble",
            &package,
            &stub,
            &packer,
            &output,
            &"0.4.8",
            &a,
            &icon,
        ],
        &env,
    );
    assert!(done.status.success(), "{}", stderr(&done));
    assert!(String::from_utf8_lossy(&done.stdout).contains("Assembled and verified"));
    let seen = events(&log);
    assert!(seen[0].starts_with("verify "), "{seen:?}");
    assert_eq!(seen[1], "pack");
    assert_eq!(seen[2], "extract");
    assert!(seen[3].starts_with("verify "), "{seen:?}");
    let digest = sha256(&output);
    let receipt: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(sidecar(&output, ".build.json")).unwrap())
            .unwrap();
    assert_eq!(
        receipt,
        serde_json::json!({
            "schema": 1,
            "version": "0.4.8",
            "source_revision": a,
            "sha256": digest,
            "size": fs::metadata(&output).unwrap().len(),
            "stub_sha256": sha256(&stub),
            "packer_sha256": sha256(&packer),
            "extracted_package_verified": true,
            "native_gui_qualified": false,
        })
    );
    assert_eq!(
        fs::read_to_string(sidecar(&output, ".sha256")).unwrap(),
        format!(
            "{digest}  {}\n",
            output.file_name().unwrap().to_string_lossy()
        )
    );
}

#[test]
fn windows_assemble_failure_publishes_no_receipt() {
    let scratch = Scratch::new();
    let (package, stub, output) = assemble_fixture(&scratch);
    let (log, packer, verifier) = recording_fixture(&scratch.0, true);
    let env = [("NARWHAL3D_VERIFY_WINDOWS_RELEASE", verifier.as_path())];
    let (a, icon) = ("a".repeat(40), icon());
    let done = run(
        &[
            &"release-orchestrate",
            &"assemble",
            &package,
            &stub,
            &packer,
            &output,
            &"0.4.8",
            &a,
            &icon,
        ],
        &env,
    );
    assert!(!done.status.success());
    assert!(stderr(&done).contains("--extract-for-verification"));
    let seen = events(&log);
    assert_eq!(seen[1], "pack");
    assert_eq!(seen[2], "extract");
    assert_eq!(seen.iter().filter(|e| e.starts_with("verify ")).count(), 1);
    assert!(!sidecar(&output, ".sha256").exists());
    assert!(!sidecar(&output, ".build.json").exists());
}

#[test]
fn windows_assemble_refuses_existing_output_before_verifier_or_pack() {
    let scratch = Scratch::new();
    let output = scratch.0.join("Narwhal_3D-0.4.8-Windows-x86_64.exe");
    fs::write(&output, b"stale").unwrap();
    let (log, packer, verifier) = recording_fixture(&scratch.0, false);
    let env = [("NARWHAL3D_VERIFY_WINDOWS_RELEASE", verifier.as_path())];
    let (package, stub) = (scratch.0.join("package"), scratch.0.join("stub.exe"));
    let (a, icon) = ("a".repeat(40), icon());
    let done = run(
        &[
            &"release-orchestrate",
            &"assemble",
            &package,
            &stub,
            &packer,
            &output,
            &"0.4.8",
            &a,
            &icon,
        ],
        &env,
    );
    assert!(!done.status.success());
    assert!(stderr(&done).contains("refusing to overwrite"));
    assert_eq!(fs::read_to_string(&log).unwrap(), "");
    assert!(!sidecar(&output, ".build.json").exists());
}

#[test]
fn picture_tracer_licenses_are_present() {
    // The executed tracer gate is native/source_tools linux_release_tests.rs.
    for name in [
        "PictureTrace-Rust-Dependencies.txt",
        "VectorCraft-MIT.txt",
        "VectorCraft-Apache-2.0.txt",
        "VectorCraft-NOTICE.txt",
    ] {
        assert!(root().join("licenses").join(name).is_file(), "{name}");
    }
}
