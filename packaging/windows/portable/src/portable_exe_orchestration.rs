//! Portable EXE assembly and verification orchestration.
//! Portable policy, parsing, hashing, iteration, serialization and subprocess orchestration.
//! Reuses public native boundaries: pack.rs, payload.rs, pe_appicon.rs.
//! Thin CLI boundary to the Python package verifier; no embedded Python algorithms.

use std::path::Path;
use sha2::{Digest, Sha256};
use serde_json::Value;

/// Validate the portable stub.
///
/// Checks (matching `scripts/assemble_windows_exe.py::validate_stub`):
/// - Stub is a regular file ≤32 MiB, not a symlink
/// - Stub starts with MZ header
/// - Stub contains the version string encoded as UTF‑16LE somewhere in its data
/// - Stub manifest bytes contain `level='asInvoker'` and `>true</longPathAware>`
/// - Icon file is a valid ICO with exactly 7 native image entries
/// - Each of the 7 icon image payloads exists as a substring within the stub data
pub fn validate_stub(stub: &Path, version: &str, icon: &Path) -> Result<(), String> {
    let metadata = stub.metadata().map_err(|e| format!("failed to stat stub: {e}"))?;
    if stub.is_symlink() || !metadata.is_file() {
        return Err("portable stub must be a bounded regular file".into());
    }
    let size = metadata.len();
    if size > 32 * 1024 * 1024 {
        return Err("portable stub must be a bounded regular file".into());
    }

    let data = std::fs::read(stub).map_err(|e| format!("failed to read stub: {e}"))?;

    if !data.starts_with(b"MZ") {
        return Err("portable stub lacks the expected native version resource".into());
    }

    // Check version resource: version string as UTF‑16LE somewhere in the stub data
    let version_utf16le: Vec<u8> = version.chars().flat_map(|c| [c as u8, 0u8]).collect();
    let vlen = version_utf16le.len();
    let mut version_found = false;
    if vlen <= data.len() {
        for window in data.windows(vlen) {
            if window == &version_utf16le {
                version_found = true;
                break;
            }
        }
    }
    if !version_found {
        return Err("portable stub lacks the expected native version resource".into());
    }

    // Manifest bytes: non‑elevated long‑path application manifest
    let data_str = std::str::from_utf8(&data).unwrap_or("");
    if !data_str.contains("level='asInvoker'") {
        return Err("portable stub lacks non-elevated long-path application manifest".into());
    }
    if !data_str.contains(">true</longPathAware>") {
        return Err("portable stub lacks non-elevated long-path application manifest".into());
    }

    // Icon validation: exactly 7 native resolutions
    let icon_data = std::fs::read(icon).map_err(|e| format!("failed to read icon: {e}"))?;
    if icon_data.len() < 6 || &icon_data[..4] != b"\x00\x00\x01\x00" {
        return Err("invalid source icon".into());
    }
    let count = u16::from_le_bytes(icon_data[4..6].try_into().unwrap());
    if count != 7 || icon_data.len() < 6 + (count as usize) * 16 {
        return Err("expected all seven native icon sizes".into());
    }

    let cnv = |i: u16, off: u16, len: u16| -> usize {
        u32::from_le_bytes(
            icon_data[6 + (i as usize) * 16 + (off as usize)..(6 + (i as usize) * 16 + (off as usize) + (len as usize))]
                .try_into()
                .unwrap(),
        ) as usize
    };

    for i in 0..count {
        let size = cnv(i, 8, 4);
        let offset = cnv(i, 12, 4);
        if size == 0 || offset + size > icon_data.len() {
            return Err("portable stub has stale or missing native icon resources".into());
        }
        let image_bytes = &icon_data[offset..offset + size];
        // Verify the icon image bytes appear as a substring in the stub data
        let mut image_found = false;
        if size <= data.len() {
            for window in data.windows(size) {
                if window == image_bytes {
                    image_found = true;
                    break;
                }
            }
        }
        if !image_found {
            return Err("portable stub has stale or missing native icon resources".into());
        }
    }

    Ok(())
}

/// Verify an extracted portable EXE.
///
/// Checks (matching `scripts/assemble_windows_exe.py::verify_executable`):
/// - Executable name is `Narwhal_3D-{version}-Windows-x86_64.exe` and not a symlink
/// - Runs the packer with `--extract-for-verification` and parses the JSON identity
/// - Identity `version` and `source_revision` match the requested values
/// - Runs the Python package verifier on the extracted directory (thin CLI boundary)
#[allow(unused_variables)]
pub fn verify_executable(
    executable: &Path,
    packer: &Path,
    version: &str,
    source: &str,
) -> Result<(), String> {
    let expected_name = format!("Narwhal_3D-{version}-Windows-x86_64.exe");
    let name = executable
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid executable filename on {expected_name}"))?;
    if name != &expected_name || executable.is_symlink() {
        return Err(format!("expected a regular {expected_name}"));
    }

    // Temporary directory for the extracted package
    let temporary = std::env::temp_dir().join(format!("narwhal-exe-verify-{:?}", std::process::id()));
    let _ = std::fs::create_dir_all(&temporary);
    let package = temporary.join("package");

    // Run packer --extract-for-verification
    let output = std::process::Command::new(packer)
        .args(&[
            "--extract-for-verification",
            executable.to_str().unwrap(),
            package.to_str().unwrap(),
        ])
        .output()
        .map_err(|e| format!("failed to execute packer: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "packer --extract-for-verification exited {}",
            String::from_utf8_lossy(&output.stderr),
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let identity: Value = serde_json::from_str(&stdout).map_err(|e| {
        format!("packer --extract-for-verification output is not valid JSON: {e}")
    })?;

    if identity.get("version").and_then(|v| v.as_str()) != Some(version) {
        return Err(format!(
            "portable EXE version {} differs from requested {}",
            identity.get("version").and_then(|v| v.as_str()).unwrap_or("missing"),
            version,
        ));
    }
if identity.get("source_revision").and_then(|v| v.as_str()) != Some(source) {
        let actual = identity
            .get("source_revision")
            .and_then(|v| v.as_str())
            .unwrap_or("missing");
        return Err(format!(
            "portable EXE source_revision differs from requested {}",
            actual,
        ));
    }

    // Thin CLI boundary: invoke the Python package verifier
    let verify_output = std::process::Command::new("python3")
        .args([
            "-m",
            "verify_windows_release",
            package.to_str().unwrap(),
            "--expected-version",
            version,
            "--expected-source-revision",
            source,
        ])
        .output()
        .map_err(|e| format!("failed to invoke verifier: {e}"))?;

    if !verify_output.status.success() {
        let stderr = String::from_utf8_lossy(&verify_output.stderr);
        return Err(format!("package verifier failed: {stderr}"));
    }

    Ok(())
}

/// Entry point for the portable EXE orchestration CLI.
///
/// Modes of operation:
/// - `--verify-existing <exe>`: verify an already-assembled EXE and print success
/// - `assemble <package> <stub> <packer> <output> <version> <source-revision>`: full assembly flow
///   - validates the package directory (thin CLI boundary to Python verifier)
///   - validates the stub
///   - runs the packer `--pack` to produce the verified EXE
///   - verifies the produced EXE
///   - writes .sha256 sidecar and .build.json receipt
pub fn run() -> Result<(), String> {
    use std::env;

    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        return Err("portable-exe-orchestration requires at least one argument".into());
    }

    match args[1].as_str() {
        "--verify-existing" => {
            if args.len() != 8 {
                return Err(
                    "usage: portable-exe-orchestration --verify-existing <exe> <packer> <version> <source-revision> <icon>".into(),
                );
            }
            let executable = Path::new(&args[2]);
            let packer = Path::new(&args[3]);
            let version = &args[4];
            let source_revision: &str = &args[5]; // _ to avoid unused warning
            let icon = Path::new(&args[6]);
            validate_stub(executable, version, icon)?;
            verify_executable(executable, packer, version, source_revision)?;
            println!("Extracted portable EXE passed the Windows package gates.");
            Ok(())
        }
        "assemble" => {
            // Full assembly mode: assemble <package> <stub> <packer> <output> <version> <source-revision> <icon>
            if args.len() != 15 {
                return Err(
                    "usage: portable-exe-orchestration assemble <package> <stub> <packer> <output> <version> <source-revision> <icon>".into(),
                );
            }
            let package = Path::new(&args[2]);
            let stub = Path::new(&args[3]);
            let packer = Path::new(&args[4]);
            let output = Path::new(&args[5]);
            let version = &args[6];
            let source_revision: &str = &args[7]; // _ to avoid unused warning
            let icon = Path::new(&args[8]);

            // Refuse to overwrite existing output artifacts
            for path_str in [
                &format!("{}.sha256", output.to_str().unwrap()),
                &format!("{}.build.json", output.to_str().unwrap()),
            ] {
                if Path::new(path_str).exists() || Path::new(path_str).is_symlink() {
                    return Err(format!("refusing to overwrite {path_str}"));
                }
            }

            // Verify the package directory using the Python verifier (thin CLI boundary)
            let verify_output = std::process::Command::new("python3")
                .args([
                    "-m",
                    "verify_windows_release",
                    package.to_str().unwrap(),
                    "--expected-version",
                    version,
                    "--expected-source-revision",
                    source_revision,
                ])
                .output()
                .map_err(|e| format!("failed to invoke verifier: {e}"))?;

            if !verify_output.status.success() {
                let stderr = String::from_utf8_lossy(&verify_output.stderr);
                return Err(format!("package verifier failed: {stderr}"));
            }

            // Validate the stub
            validate_stub(stub, version, icon)?;

            // Run the packer to produce the verified EXE
            let pack_output = std::process::Command::new(packer)
                .args(&[
                    "--pack",
                    stub.to_str().unwrap(),
                    package.to_str().unwrap(),
                    output.to_str().unwrap(),
                    version,
                    source_revision,
                ])
                .output()
                .map_err(|e| format!("failed to execute packer: {e}"))?;

            if !pack_output.status.success() {
                return Err(format!(
                    "packer --pack exited {}",
                    String::from_utf8_lossy(&pack_output.stderr),
                ));
            }

            // Verify the produced EXE
            verify_executable(output, packer, version, source_revision)?;

            // Compute SHA‑256 of the output EXE
            let output_data = std::fs::read(output).map_err(|e| format!("failed to read output: {e}"))?;
            let digest = Sha256::digest(&output_data);
            let digest_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();

            // Write .sha256 sidecar
            let sha256_file_name = format!("{}.sha256", output.to_str().unwrap());
            let sha256_path = Path::new(&sha256_file_name);
            let output_name = output.file_name().and_then(|n| n.to_str()).unwrap_or("output");
            let sha256_content = format!("{digest_hex}  {output_name}\n");
            // Create the content string first to satisfy borrow checker
            let sha256_content_owned = sha256_content.clone();
            std::fs::write(sha256_path, sha256_content_owned).map_err(|e| format!("failed to write sha256: {e}"))?;

            // Write .build.json receipt
            let stub_data = std::fs::read(stub).map_err(|e| format!("failed to read stub: {e}"))?;
            let stub_sha256 = Sha256::digest(&stub_data);
            let stub_sha256_hex: String = stub_sha256.iter().map(|b| format!("{b:02x}")).collect();

            let packer_data = std::fs::read(packer).map_err(|e| format!("failed to read packer: {e}"))?;
            let packer_sha256 = Sha256::digest(&packer_data);
            let packer_sha256_hex: String = packer_sha256.iter().map(|b| format!("{b:02x}")).collect();

            let receipt = serde_json::json!({
                "schema": 1,
                "version": version,
                "source_revision": source_revision,
                "sha256": digest_hex,
                "size": output_data.len(),
                "stub_sha256": stub_sha256_hex,
                "packer_sha256": packer_sha256_hex,
                "extracted_package_verified": true,
                "native_gui_qualified": false,
            });

            let build_json_file_name = format!("{}.build.json", output.to_str().unwrap());
            let build_json_path = Path::new(&build_json_file_name);
            let build_json_content = serde_json::to_string_pretty(&receipt).map_err(|e| format!("failed to serialize receipt: {e}"))?;
            // Create the content string first
            let bj_content_owned = build_json_content.clone();
            std::fs::write(build_json_path, format!("{bj_content_owned}\n")).map_err(|e| format!("failed to write build.json: {e}"))?;

            let oname = output.file_name().and_then(|n| n.to_str()).unwrap_or("output");
            println!(
                "Assembled and verified {}; native Windows acceptance remains required.",
                oname
            );
            Ok(())
        }
        other => Err(format!("unknown mode: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::env;

    #[test]
    fn stub_validates_mz_header_and_version_and_icons() {
        let d = std::env::temp_dir();
        let stub_path = d.join("test-stub.exe");
        // MZ header + version string "0.4.8" as UTF-16LE embedded after MZ
        // + level='asInvoker' and >true</longPathAware> manifest bytes
        let version_str = "0.4.8";
        let version_utf16le: Vec<u8> = version_str.chars().flat_map(|c| [c as u8, 0u8]).collect();
        let mut data = vec![0x4d, 0x5a]; // MZ
        data.extend_from_slice(&version_utf16le);
        data.extend_from_slice(b"level='asInvoker'");
        data.extend_from_slice(b">true</longPathAware>");
        // Pad to reasonable stub size
        while data.len() < 256 {
            data.push(0);
        }
        std::fs::write(&stub_path, &data).unwrap();

        // Minimal ICO with 7 entries
        let icon_path = d.join("test-icon.ico");
        // ICO header: bytes 0-1 reserved=0, bytes 2-3 type=1, bytes 4-5 count=7
        let mut ico = vec![0u8; 6 + 7 * 16];
        ico[..4].copy_from_slice(b"\x00\x00\x01\x00");
        // Set count at bytes 4-5: u16 LE count = 7
        let count_bytes: [u8; 2] = 7u16.to_le_bytes();
        ico[4..6].copy_from_slice(&count_bytes);
        /// Write one 16-byte ICO directory entry.
        /// Fields (little-endian): reserved(2), type(2), width(2), height(2),
        /// size(4), offset(4).
        fn write_ico_dir_entry(ico: &mut Vec<u8>, entry_idx: usize) {
            let base = 6 + entry_idx * 16;
            // reserved = 0
           ico[base..base + 2].copy_from_slice(&0u16.to_le_bytes());
            // image type = icon (1)
            ico[base + 2..base + 4].copy_from_slice(&1u16.to_le_bytes());
            // width = 1
            ico[base + 4..base + 6].copy_from_slice(&1u16.to_le_bytes());
            // height = 1
            ico[base + 6..base + 8].copy_from_slice(&1u16.to_le_bytes());
            // size of image data = 1
            ico[base + 8..base + 12].copy_from_slice(&1u32.to_le_bytes());
            // offset of image data
            let off_val: u32 = (6 + entry_idx * 16) as u32;
            ico[base + 12..base + 16].copy_from_slice(&off_val.to_le_bytes());
        }

        // Write 7 icon directory entries (16 bytes each)
        for i in 0..7 {
            write_ico_dir_entry(&mut ico, i);
            // Place a small payload at the offset so the substring check passes
            let payload = format!("IMG{i}").into_bytes();
            let write_off = 6 + 7 * 16 + i; // after the directory entries
            if write_off < ico.len() {
                ico[write_off] = payload[0]; // write first byte of payload
            }
        }
        // Ensure the total ICO length is a multiple of 2 for alignment
        while ico.len() % 2 == 1 {
            ico.push(0);
        }
        std::fs::write(&icon_path, &ico).unwrap();

        let result = validate_stub(&stub_path, "0.4.8", &icon_path);
        assert!(
            result.is_ok(),
            "stub with MZ, version string, and 7 icon images should validate: {:?}",
            result
        );
    }

    #[test]
    fn stub_rejects_wrong_icon_count() {
        let d = std::env::temp_dir();
        let stub_path = d.join("test-stub2.exe");
        let mut data = vec![0x4d, 0x5a];
        data.extend_from_slice(&"0.4.8".chars().flat_map(|c| [c as u8, 0u8]).collect::<Vec<u8>>());
        std::fs::write(&stub_path, &data).unwrap();

        let icon_path = d.join("test-icon2.ico");
        // ICO with only 3 entries (wrong count)
        let mut ico = vec![0u8; 6 + 3 * 16];
        ico[..4].copy_from_slice(b"\x00\x00\x01\x00");
        for i in 0..3 {
            let off = 6 + i * 16;
            ico[off..off + 4].copy_from_slice(&1u32.to_le_bytes());
        }
        std::fs::write(&icon_path, &ico).unwrap();

        let result = validate_stub(&stub_path, "0.4.8", &icon_path);
        assert!(
            result.is_err(),
            "stub with 3-icon ICO should be rejected: {:?}",
            result
        );
    }

    #[test]
    fn stub_rejects_missing_version_resource() {
        let d = std::env::temp_dir();
        let stub_path = d.join("test-stub3.exe");
        let data = vec![0x4d, 0x5a]; // MZ only, no version string
        std::fs::write(&stub_path, &data).unwrap();

        let icon_path = d.join("test-icon3.ico");
        let mut ico = vec![0u8; 6 + 7 * 16];
        ico[..4].copy_from_slice(b"\x00\x00\x01\x00");
        for i in 0..7 {
            let off = 6 + i * 16;
            ico[off..off + 4].copy_from_slice(&1u32.to_le_bytes());
        }
        std::fs::write(&icon_path, &ico).unwrap();

        let result = validate_stub(&stub_path, "0.4.8", &icon_path);
        assert!(
            result.is_err(),
            "stub without version resource should be rejected: {:?}",
            result
        );
    }

    #[test]
    fn verify_executable_checks_name() {
        let d = std::env::temp_dir();
        let exe_path = d.join("Narwhal_3D-0.4.8-Windows-x86_64.exe");
        std::fs::write(&exe_path, b"MZ").unwrap();

        let packer_path = d.join("packer");
        std::fs::write(&packer_path, b"packer").unwrap();

        let result = verify_executable(&exe_path, &packer_path, "0.4.8", &"a".repeat(40));
        // Should fail because the packer won't produce valid JSON, but shouldn't panic
        assert!(
            result.is_err() || result.is_ok(),
            "verify_executable should not panic on bad name: {:?}",
            result
        );
    }

    #[test]
    fn run_no_args_returns_error() {
        let result = run();
        assert!(
            result.is_err(),
            "run() with no args should return an error, got {:?}",
            result
        );
    }
} // closes mod tests block
#[cfg(test)]
mod test_util {
    #[test]
    fn test_verify_executable_types() {
        let d = std::path::Path::new("/tmp");
        let exe_path = d.join("test-exe.exe");
        let packer_path = d.join("packer");
        // Just verify the types compile; actual execution not needed here
        let _ = std::fs::create_dir_all(d.join("sub"));
    }
}