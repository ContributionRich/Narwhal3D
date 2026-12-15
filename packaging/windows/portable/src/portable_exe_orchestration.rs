//! Portable EXE assembly and verification orchestration.
//!
//! Reachable production entry: the portable executable's
//! `release-orchestrate` subcommand, dispatched from `main.rs` to
//! [`run`]. It replaces the former Python assembly script while
//! preserving its CLI shapes, refusal ordering and receipt fields:
//!
//! ```text
//! <exe> release-orchestrate validate-stub <stub> <version> <icon>
//! <exe> release-orchestrate --verify-existing <exe> <packer> <version> <source-revision> <icon>
//! <exe> release-orchestrate assemble <package> <stub> <packer> <output> <version> <source-revision> <icon>
//! ```
//!
//! The Windows package verifier is the Rust `narwhal-source-tools
//! windows-release verify` subcommand (native/source_tools), run as a
//! subprocess. It is located through the `NARWHAL3D_VERIFY_WINDOWS_RELEASE`
//! environment variable (an executable), or by searching ancestors of the
//! executable and the working directory for the source-tools transport build
//! (Windows) or `scripts/source_tools.sh` (POSIX). A missing verifier fails
//! closed by name.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Environment variable naming the retained package-verifier script.
pub const PACKAGE_VERIFIER_ENV: &str = "NARWHAL3D_VERIFY_WINDOWS_RELEASE";

/// Subprocess timeout the former Python script used for pack/extract.
const SUBPROCESS_TIMEOUT_SECS: u64 = 1800;

const USAGE_ASSEMBLE: &str =
    "usage: release-orchestrate assemble <package> <stub> <packer> <output> <version> <source-revision> <icon>";
const USAGE_VERIFY: &str =
    "usage: release-orchestrate --verify-existing <exe> <packer> <version> <source-revision> <icon>";
const USAGE_VALIDATE_STUB: &str =
    "usage: release-orchestrate validate-stub <stub> <version> <icon>";
const USAGE_GENERAL: &str =
    "usage: release-orchestrate <assemble|--verify-existing|validate-stub> ...";

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    needle.len() <= haystack.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Fail-closed copy of the shared prerelease policy: only `0.4.x`
/// versions (with an optional prerelease suffix) may be packaged.
fn validate_preview_version(version: &str) -> Result<(), String> {
    let capped = || {
        "release versions are capped at 0.4.x while Narwhal 3D is an early prerelease".to_string()
    };
    let Some(rest) = version.strip_prefix("0.4.") else {
        return Err(capped());
    };
    let (patch, suffix) = match rest.split_once('-') {
        Some((patch, suffix)) => (patch, Some(suffix)),
        None => (rest, None),
    };
    if patch.is_empty()
        || !patch.bytes().all(|b| b.is_ascii_digit())
        || (patch != "0" && patch.starts_with('0'))
    {
        return Err(capped());
    }
    if let Some(suffix) = suffix {
        let mut chars = suffix.chars();
        let valid_first = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
        let valid_rest = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !valid_first || !valid_rest {
            return Err(capped());
        }
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

struct CapturedOutput {
    status_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Run a child to completion with captured output and a hard timeout.
/// On timeout the child is killed and an error is returned, so no
/// success path can bypass a hung packer/verifier.
fn run_capture(
    mut command: Command,
    what: &str,
    timeout_secs: u64,
) -> Result<CapturedOutput, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("failed to execute {what}: {e}"))?;
    let mut stdout_pipe = child.stdout.take().expect("stdout piped");
    let mut stderr_pipe = child.stderr.take().expect("stderr piped");
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(format!("{what} timed out after {timeout_secs}s"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("failed to wait for {what}: {e}")),
        }
    };
    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    Ok(CapturedOutput {
        status_code: status.code(),
        stdout,
        stderr,
    })
}

/// Unique temporary directory beside `parent`, removed on drop even
/// when verification fails, mirroring `tempfile.TemporaryDirectory`.
struct TemporaryDirectory {
    path: PathBuf,
}

impl TemporaryDirectory {
    fn new(parent: &Path) -> Result<Self, String> {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..100 {
            let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let name = format!(
                "narwhal-exe-verify-{}-{nanos}-{counter}",
                std::process::id()
            );
            let path = if parent.as_os_str().is_empty() {
                PathBuf::from(name)
            } else {
                parent.join(name)
            };
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "failed to create verification directory {}: {e}",
                        path.display()
                    ))
                }
            }
        }
        Err("failed to create a unique verification directory".into())
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Locate the Rust package verifier. An explicit
/// `NARWHAL3D_VERIFY_WINDOWS_RELEASE` executable wins; otherwise ancestors
/// of the executable and of the working directory are searched for the
/// source-tools transport build or launcher. Missing means fail closed.
fn package_verifier() -> Result<PathBuf, String> {
    if let Ok(selected) = std::env::var(PACKAGE_VERIFIER_ENV) {
        if !selected.trim().is_empty() {
            let path = PathBuf::from(selected);
            if path.is_file() {
                return Ok(path);
            }
            return Err(format!(
                "package verifier not found at {} ({PACKAGE_VERIFIER_ENV})",
                path.display()
            ));
        }
    }
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(executable) = std::env::current_exe() {
        if let Some(dir) = executable.parent() {
            starts.push(dir.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    let relative = if cfg!(windows) {
        "native/source_tools/target/transport-host/x86_64-pc-windows-msvc/release/narwhal-source-tools.exe"
    } else {
        "scripts/source_tools.sh"
    };
    let mut seen = std::collections::BTreeSet::new();
    for start in &starts {
        for ancestor in start.ancestors() {
            let candidate = ancestor.join(relative);
            if seen.insert(candidate.clone()) && candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "package verifier not found: set {PACKAGE_VERIFIER_ENV} to the narwhal-source-tools executable"
    ))
}

/// Host-CLI boundary to the Rust Windows package verifier.
fn verify_package_directory(package: &Path, version: &str, source: &str) -> Result<(), String> {
    let verifier = package_verifier()?;
    let mut command = Command::new(&verifier);
    command
        .arg("windows-release")
        .arg("verify")
        .arg(package)
        .arg("--expected-version")
        .arg(version)
        .arg("--expected-source-revision")
        .arg(source);
    let output = run_capture(command, "package verifier", SUBPROCESS_TIMEOUT_SECS)?;
    if output.status_code != Some(0) {
        return Err(format!(
            "package verifier failed: {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    Ok(())
}

/// Validate the portable stub.
///
/// Checks, preserving the former Python `validate_stub` literals:
/// - Stub is a regular file ≤32 MiB, not a symlink
/// - Stub starts with MZ header and contains the version string as UTF‑16LE
/// - Stub manifest bytes contain `level='asInvoker'` and `>true</longPathAware>`
/// - Icon file is a valid ICO with exactly 7 native image entries
/// - Each of the 7 icon image payloads exists as a substring within the stub data
pub fn validate_stub(stub: &Path, version: &str, icon: &Path) -> Result<(), String> {
    let metadata = match stub.metadata() {
        Ok(metadata) => metadata,
        Err(_) => return Err("portable stub must be a bounded regular file".into()),
    };
    if stub.is_symlink() || !metadata.is_file() || metadata.len() > 32 * 1024 * 1024 {
        return Err("portable stub must be a bounded regular file".into());
    }

    let data = std::fs::read(stub).map_err(|e| format!("failed to read stub: {e}"))?;

    // Version resource: version string as UTF-16LE somewhere in the stub.
    let mut version_utf16le = Vec::new();
    for unit in version.encode_utf16() {
        version_utf16le.extend(unit.to_le_bytes());
    }
    if !data.starts_with(b"MZ") || !contains_subslice(&data, &version_utf16le) {
        return Err("portable stub lacks the expected native version resource".into());
    }

    // Manifest bytes: non-elevated long-path application manifest.
    if !contains_subslice(&data, b"level='asInvoker'")
        || !contains_subslice(&data, b">true</longPathAware>")
    {
        return Err("portable stub lacks non-elevated long-path application manifest".into());
    }

    // Icon validation: exactly 7 native resolutions.
    let icon_data = std::fs::read(icon).map_err(|e| format!("failed to read icon: {e}"))?;
    if icon_data.len() < 6 || &icon_data[..4] != b"\x00\x00\x01\x00" {
        return Err("invalid source icon".into());
    }
    let count = u16::from_le_bytes(icon_data[4..6].try_into().unwrap());
    if count != 7 || icon_data.len() < 6 + (count as usize) * 16 {
        return Err("expected all seven native icon sizes".into());
    }

    for index in 0..count as usize {
        let base = 6 + index * 16;
        let read_u32 = |offset: usize| -> Option<u32> {
            icon_data
                .get(base + offset..base + offset + 4)
                .and_then(|bytes| bytes.try_into().ok())
                .map(u32::from_le_bytes)
        };
        let (Some(size), Some(offset)) = (read_u32(8), read_u32(12)) else {
            return Err("portable stub has stale or missing native icon resources".into());
        };
        let (size, offset) = (size as usize, offset as usize);
        let stale = size == 0
            || offset
                .checked_add(size)
                .is_none_or(|end| end > icon_data.len())
            || !contains_subslice(&data, &icon_data[offset..offset + size]);
        if stale {
            return Err("portable stub has stale or missing native icon resources".into());
        }
    }

    Ok(())
}

/// Verify an extracted portable EXE.
///
/// Checks, preserving the former Python `verify_executable` order:
/// - Executable name is `Narwhal_3D-{version}-Windows-x86_64.exe` and not a symlink
/// - Runs the packer with `--extract-for-verification` into a fresh
///   temporary directory beside the EXE (removed afterwards, on both
///   success and failure) and parses the JSON identity
/// - Identity `version` and `source_revision` match the requested values
/// - Runs the retained package verifier (thin host CLI boundary) on
///   the extracted directory; the verifier is never invoked when the
///   identity differs
pub fn verify_executable(
    executable: &Path,
    packer: &Path,
    version: &str,
    source: &str,
) -> Result<(), String> {
    let expected_name = format!("Narwhal_3D-{version}-Windows-x86_64.exe");
    let name_ok = executable
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == expected_name);
    if !name_ok || executable.is_symlink() {
        return Err(format!("expected a regular {expected_name}"));
    }

    let parent = executable.parent().unwrap_or_else(|| Path::new(""));
    let temporary = TemporaryDirectory::new(parent)?;
    let package = temporary.path.join("package");

    let mut command = Command::new(packer);
    command
        .arg("--extract-for-verification")
        .arg(executable)
        .arg(&package);
    let output = run_capture(command, "packer", SUBPROCESS_TIMEOUT_SECS)?;
    if output.status_code != Some(0) {
        return Err(format!(
            "packer --extract-for-verification exited {}: {}",
            output
                .status_code
                .map_or_else(|| "unknown".to_string(), |c| c.to_string()),
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let identity: Value = serde_json::from_str(&stdout)
        .map_err(|e| format!("packer --extract-for-verification output is not valid JSON: {e}"))?;
    if identity.get("version").and_then(Value::as_str) != Some(version)
        || identity.get("source_revision").and_then(Value::as_str) != Some(source)
    {
        return Err("portable EXE identity differs from the requested release".into());
    }

    verify_package_directory(&package, version, source)
}

/// Entry point for the `release-orchestrate` dispatch in `main.rs`.
///
/// `args` is the full process argv including the program name;
/// `args[1]` must be `release-orchestrate`. Argument counts include
/// both the program and `release-orchestrate`:
///
/// - `validate-stub`: 6 argv entries
/// - `--verify-existing`: 8 argv entries
/// - `assemble`: 10 argv entries
///
/// Ordering preserves the former Python CLI: preview-version
/// validation, strict packer resolution, refusal to overwrite the
/// output/sidecars, package verification, stub validation, packing,
/// extract-and-verify, and only then the `.sha256`/`.build.json`
/// receipt. A failure before the receipt publishes no receipt.
pub fn run(args: &[OsString]) -> Result<(), String> {
    if args.len() < 3 || args[1].to_str() != Some("release-orchestrate") {
        return Err(USAGE_GENERAL.into());
    }

    match args[2].to_str() {
        Some("validate-stub") => {
            if args.len() != 6 {
                return Err(USAGE_VALIDATE_STUB.into());
            }
            let stub = Path::new(&args[3]);
            let version = args[4]
                .to_str()
                .ok_or_else(|| "version must be Unicode".to_string())?;
            let icon = Path::new(&args[5]);
            validate_stub(stub, version, icon)
        }
        Some("--verify-existing") => {
            if args.len() != 8 {
                return Err(USAGE_VERIFY.into());
            }
            let executable = Path::new(&args[3]);
            let packer_arg = Path::new(&args[4]);
            let version = args[5]
                .to_str()
                .ok_or_else(|| "version must be Unicode".to_string())?
                .to_string();
            let source_revision = args[6]
                .to_str()
                .ok_or_else(|| "source-revision must be Unicode".to_string())?
                .to_string();
            let icon = Path::new(&args[7]);
            // Former Python order for --verify-existing: preview
            // policy, then strict packer resolution, then verify.
            validate_preview_version(&version)?;
            let packer = std::fs::canonicalize(packer_arg)
                .map_err(|e| format!("packer not found: {}: {e}", packer_arg.display()))?;
            // The former Python --verify-existing never ran the stub
            // check: a real EXE carries the whole payload and exceeds
            // the 32 MiB stub bound. The icon argument is accepted for
            // argv compatibility only.
            let _ = icon;
            verify_executable(executable, &packer, &version, &source_revision)?;
            println!("Extracted portable EXE passed the Windows package gates.");
            Ok(())
        }
        Some("assemble") => {
            if args.len() != 10 {
                return Err(USAGE_ASSEMBLE.into());
            }
            let package = Path::new(&args[3]);
            let stub = Path::new(&args[4]);
            let packer_arg = Path::new(&args[5]);
            let output = Path::new(&args[6]);
            let version = args[7]
                .to_str()
                .ok_or_else(|| "version must be Unicode".to_string())?
                .to_string();
            let source_revision = args[8]
                .to_str()
                .ok_or_else(|| "source-revision must be Unicode".to_string())?
                .to_string();
            let icon = Path::new(&args[9]);

            // Former Python order: preview policy, strict packer
            // resolution, then refuse any existing output artifact
            // (the output itself, its checksum, or its receipt)
            // before the package verifier, stub check or packer run.
            validate_preview_version(&version)?;
            let packer = std::fs::canonicalize(packer_arg)
                .map_err(|e| format!("packer not found: {}: {e}", packer_arg.display()))?;
            for artifact in [
                output.to_path_buf(),
                PathBuf::from(format!("{}.sha256", output.display())),
                PathBuf::from(format!("{}.build.json", output.display())),
            ] {
                if artifact.symlink_metadata().is_ok() {
                    return Err(format!("refusing to overwrite {}", artifact.display()));
                }
            }

            verify_package_directory(package, &version, &source_revision)?;
            validate_stub(stub, &version, icon)?;

            let mut command = Command::new(&packer);
            command
                .arg("--pack")
                .arg(stub)
                .arg(package)
                .arg(output)
                .arg(&version)
                .arg(&source_revision);
            let pack_output = run_capture(command, "packer", SUBPROCESS_TIMEOUT_SECS)?;
            if pack_output.status_code != Some(0) {
                return Err(format!(
                    "packer --pack exited {}: {}",
                    pack_output
                        .status_code
                        .map_or_else(|| "unknown".to_string(), |c| c.to_string()),
                    String::from_utf8_lossy(&pack_output.stderr).trim_end()
                ));
            }

            // Extract-before-receipt: the receipt below is published
            // only after the produced EXE has been extracted and the
            // extracted package verified.
            verify_executable(output, &packer, &version, &source_revision)?;

            let digest = sha256_file(output)?;
            let size = std::fs::metadata(output)
                .map_err(|e| format!("failed to stat output: {e}"))?
                .len();
            let output_name = output
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("output");
            std::fs::write(
                format!("{}.sha256", output.display()),
                format!("{digest}  {output_name}\n"),
            )
            .map_err(|e| format!("failed to write sha256: {e}"))?;

            let stub_sha256 = sha256_file(stub)?;
            let packer_sha256 = sha256_file(&packer)?;
            let quote =
                |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into());
            let receipt = format!(
                "{{\n  \"schema\": 1,\n  \"version\": {},\n  \"source_revision\": {},\n  \"sha256\": {},\n  \"size\": {},\n  \"stub_sha256\": {},\n  \"packer_sha256\": {},\n  \"extracted_package_verified\": true,\n  \"native_gui_qualified\": false\n}}\n",
                quote(&version),
                quote(&source_revision),
                quote(&digest),
                size,
                quote(&stub_sha256),
                quote(&packer_sha256),
            );
            std::fs::write(format!("{}.build.json", output.display()), receipt)
                .map_err(|e| format!("failed to write build.json: {e}"))?;

            println!(
                "Assembled and verified {output_name}; native Windows acceptance remains required."
            );
            Ok(())
        }
        Some(other) => Err(format!("unknown release-orchestrate mode: {other}")),
        None => Err(USAGE_GENERAL.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn test_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-portable-orchestration-{label}-{}-{counter}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn argv(parts: &[&str]) -> Vec<OsString> {
        parts.iter().map(OsString::from).collect()
    }

    fn make_icon(payloads: &[Vec<u8>]) -> Vec<u8> {
        let count = payloads.len() as u16;
        let header_len = 6 + payloads.len() * 16;
        let mut ico = Vec::new();
        ico.extend_from_slice(b"\x00\x00\x01\x00");
        ico.extend_from_slice(&count.to_le_bytes());
        let mut offset = header_len as u32;
        for payload in payloads {
            ico.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
            ico.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            ico.extend_from_slice(&offset.to_le_bytes());
            offset += payload.len() as u32;
        }
        for payload in payloads {
            ico.extend_from_slice(payload);
        }
        ico
    }

    fn make_stub(version: &str, manifest: bool, payloads: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0x4d, 0x5a];
        for unit in version.encode_utf16() {
            data.extend(unit.to_le_bytes());
        }
        if manifest {
            data.extend_from_slice(b"level='asInvoker' >true</longPathAware>");
        }
        for payload in payloads {
            data.extend_from_slice(payload);
        }
        data
    }

    fn seven_payloads() -> Vec<Vec<u8>> {
        (0..7u8).map(|i| vec![b'A' + i; 8]).collect()
    }

    #[test]
    fn stub_validates_mz_header_and_version_and_icons() {
        let dir = test_dir("valid-stub");
        let payloads = seven_payloads();
        let stub = dir.join("stub.exe");
        std::fs::write(&stub, make_stub("0.4.8", true, &payloads)).unwrap();
        let icon = dir.join("icon.ico");
        std::fs::write(&icon, make_icon(&payloads)).unwrap();
        assert_eq!(validate_stub(&stub, "0.4.8", &icon), Ok(()));
        // The validate-stub CLI form reaches the same production check.
        let args = argv(&[
            "portable",
            "release-orchestrate",
            "validate-stub",
            stub.to_str().unwrap(),
            "0.4.8",
            icon.to_str().unwrap(),
        ]);
        assert_eq!(run(&args), Ok(()));
    }

    #[test]
    fn stub_rejects_wrong_version_missing_manifest_and_missing_icons() {
        let dir = test_dir("reject-stub");
        let payloads = seven_payloads();
        let icon = dir.join("icon.ico");
        std::fs::write(&icon, make_icon(&payloads)).unwrap();

        let stub = dir.join("stub.exe");
        std::fs::write(&stub, make_stub("0.4.8", true, &payloads)).unwrap();
        assert_eq!(
            validate_stub(&stub, "0.4.9", &icon),
            Err("portable stub lacks the expected native version resource".into())
        );

        std::fs::write(&stub, make_stub("0.4.8", true, &[])).unwrap();
        assert_eq!(
            validate_stub(&stub, "0.4.8", &icon),
            Err("portable stub has stale or missing native icon resources".into())
        );

        std::fs::write(&stub, make_stub("0.4.8", false, &payloads)).unwrap();
        assert_eq!(
            validate_stub(&stub, "0.4.8", &icon),
            Err("portable stub lacks non-elevated long-path application manifest".into())
        );
    }

    #[test]
    fn stub_rejects_wrong_icon_count_and_missing_file() {
        let dir = test_dir("icon-count");
        let three = seven_payloads()[..3].to_vec();
        let stub = dir.join("stub.exe");
        std::fs::write(&stub, make_stub("0.4.8", true, &three)).unwrap();
        let icon = dir.join("icon.ico");
        std::fs::write(&icon, make_icon(&three)).unwrap();
        assert_eq!(
            validate_stub(&stub, "0.4.8", &icon),
            Err("expected all seven native icon sizes".into())
        );
        assert_eq!(
            validate_stub(&dir.join("missing.exe"), "0.4.8", &icon),
            Err("portable stub must be a bounded regular file".into())
        );
    }

    #[test]
    fn verify_executable_rejects_wrong_name_before_invoking_packer() {
        let dir = test_dir("wrong-name");
        let exe = dir.join("Narwhal_3D-0.4.9-Windows-x86_64.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        assert_eq!(
            verify_executable(&exe, &dir.join("no-such-packer"), "0.4.8", &"a".repeat(40)),
            Err("expected a regular Narwhal_3D-0.4.8-Windows-x86_64.exe".into())
        );
    }

    #[test]
    fn run_accepts_documented_argc_and_preserves_refusal_ordering() {
        // No dispatch token / no mode is a usage error, not a pack.
        assert!(run(&argv(&["portable"])).is_err());
        assert!(run(&argv(&["portable", "release-orchestrate"])).is_err());
        assert!(run(&argv(&["portable", "release-orchestrate", "assemble"]))
            .unwrap_err()
            .contains("assemble <package>"));

        let dir = test_dir("run-ordering");
        let source = "a".repeat(40);

        // Documented assemble argv has 10 entries including program
        // and `release-orchestrate`; a missing packer is reported
        // only after preview-version validation passes.
        let missing_packer = dir.join("no-such-packer");
        let args = argv(&[
            "portable",
            "release-orchestrate",
            "assemble",
            dir.to_str().unwrap(),
            dir.to_str().unwrap(),
            missing_packer.to_str().unwrap(),
            dir.join("out.exe").to_str().unwrap(),
            "0.5.0",
            &source,
            dir.to_str().unwrap(),
        ]);
        assert!(run(&args).unwrap_err().contains("capped at 0.4.x"));
        let args = argv(&[
            "portable",
            "release-orchestrate",
            "assemble",
            dir.to_str().unwrap(),
            dir.to_str().unwrap(),
            missing_packer.to_str().unwrap(),
            dir.join("out.exe").to_str().unwrap(),
            "0.4.8",
            &source,
            dir.to_str().unwrap(),
        ]);
        assert!(run(&args).unwrap_err().contains("packer not found"));

        // Documented verify argv has 8 entries; same preview-first
        // and strict-packer ordering before any stub/extract work.
        let args = argv(&[
            "portable",
            "release-orchestrate",
            "--verify-existing",
            dir.join("Narwhal_3D-0.4.8-Windows-x86_64.exe")
                .to_str()
                .unwrap(),
            missing_packer.to_str().unwrap(),
            "0.4.8",
            &source,
            dir.to_str().unwrap(),
        ]);
        assert!(run(&args).unwrap_err().contains("packer not found"));

        // Existing sidecar refusal fires before the package verifier
        // or packer: the package path does not exist here, yet the
        // refusal is the reported error and no receipt appears.
        let packer = dir.join("packer");
        std::fs::write(&packer, b"packer").unwrap();
        let output = dir.join("Narwhal_3D-0.4.8-Windows-x86_64.exe");
        std::fs::write(
            PathBuf::from(format!("{}.sha256", output.display())),
            b"stale\n",
        )
        .unwrap();
        let args = argv(&[
            "portable",
            "release-orchestrate",
            "assemble",
            dir.join("no-such-package").to_str().unwrap(),
            dir.join("no-such-stub").to_str().unwrap(),
            packer.to_str().unwrap(),
            output.to_str().unwrap(),
            "0.4.8",
            &source,
            dir.to_str().unwrap(),
        ]);
        let error = run(&args).unwrap_err();
        assert!(error.contains("refusing to overwrite"), "{error}");
        assert!(!PathBuf::from(format!("{}.build.json", output.display())).exists());
    }

    #[test]
    fn verify_existing_admits_a_full_size_executable_past_the_stub_bound() {
        // A real portable EXE carries the whole payload (> 32 MiB);
        // --verify-existing must reach the packer, not the stub bound.
        let dir = test_dir("verify-existing-large");
        let exe = dir.join("Narwhal_3D-0.4.8-Windows-x86_64.exe");
        let file = std::fs::File::create(&exe).unwrap();
        file.set_len(33 * 1024 * 1024).unwrap();
        let packer = dir.join("packer");
        std::fs::write(&packer, b"not executable").unwrap();
        let args = argv(&[
            "portable",
            "release-orchestrate",
            "--verify-existing",
            exe.to_str().unwrap(),
            packer.to_str().unwrap(),
            "0.4.8",
            &"a".repeat(40),
            dir.to_str().unwrap(),
        ]);
        let error = run(&args).unwrap_err();
        assert!(!error.contains("bounded regular file"), "{error}");
    }

    #[test]
    fn preview_version_policy_matches_release_policy() {
        for valid in ["0.4.0", "0.4.8", "0.4.11", "0.4.8-rc.1"] {
            assert!(validate_preview_version(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "0.5.0",
            "0.4.08",
            "0.4.",
            "v0.4.8",
            "0.4.8-",
            "0.4.8-rc/1",
            "",
        ] {
            assert!(validate_preview_version(invalid).is_err(), "{invalid}");
        }
    }
}
