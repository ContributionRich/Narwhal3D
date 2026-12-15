//! Windows bridge packaging provenance receipt and transactional upgrade/rollback policy (#237).
//!
//! Dependency-free Rust so `native/startup` stays offline/locked with zero extra crates.
//! Records and verifies compiler identity, CRT identity (`/MD`, `ucrtbase.dll`,
//! `vcruntime140.dll`), artifact SHA-256 digests, PE32+ x86_64 DLL invariants, and
//! transactional installed-candidate upgrade and rollback.
//!
//! Status: NOT YET QUALIFIED ON WINDOWS. On Linux only the receipt format, SHA-256,
//! synthetic PE bytes and the filesystem transaction logic are tested. The MSVC build,
//! real CRT identity, `LoadLibraryExW` admission and NTFS lock release have not been run
//! on a Windows host. `upgrade_candidate` and `rollback_candidate` are library-only: no
//! installer or startup path calls them yet.

use crate::admission;
use crate::pe;
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const RECEIPT_SCHEMA: u32 = 1;
pub const WINDOWS_PLATFORM: &str = "windows-x86_64";
pub const WINDOWS_TARGET_TRIPLE: &str = "x86_64-pc-windows-msvc";
pub const EXPECTED_CRT_LINKAGE: &str = "dynamic-release (/MD)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerIdentity {
    pub rustc_version: String,
    pub msvc_cl_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrtIdentity {
    pub linkage: String,
    pub ucrtbase_sha256: String,
    pub vcruntime140_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactRecord {
    pub relative_path: String,
    pub kind: String,
    pub size: u64,
    pub sha256: String,
    pub pe_machine: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsBridgeReceipt {
    pub schema: u32,
    pub platform: String,
    pub target_triple: String,
    pub candidate_version: String,
    pub compiler: CompilerIdentity,
    pub crt: CrtIdentity,
    pub artifacts: Vec<ArtifactRecord>,
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_relative_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() || raw.contains('\\') || raw.contains(':') || raw.starts_with('/') {
        return Err(format!("receipt path must be relative POSIX-style: {raw}"));
    }
    let mut out = PathBuf::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("receipt path contains forbidden segment: {raw}"));
        }
        let p = Path::new(segment);
        let mut comps = p.components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(s)), None) => out.push(s),
            _ => return Err(format!("receipt path contains invalid component: {raw}")),
        }
    }
    Ok(out)
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl WindowsBridgeReceipt {
    /// Validate schema, platform, compiler/CRT identity and artifact metadata.
    pub fn validate_metadata(&self) -> Result<(), String> {
        if self.schema != RECEIPT_SCHEMA {
            return Err(format!(
                "unsupported receipt schema {}, expected {RECEIPT_SCHEMA}",
                self.schema
            ));
        }
        if self.platform != WINDOWS_PLATFORM {
            return Err(format!(
                "unsupported receipt platform {}, expected {WINDOWS_PLATFORM}",
                self.platform
            ));
        }
        if self.target_triple != WINDOWS_TARGET_TRIPLE {
            return Err(format!(
                "unsupported receipt target {}, expected {WINDOWS_TARGET_TRIPLE}",
                self.target_triple
            ));
        }
        if self.candidate_version.trim().is_empty() {
            return Err("receipt missing candidate_version".to_owned());
        }
        if self.compiler.rustc_version.trim().is_empty() {
            return Err("receipt missing compiler.rustc_version".to_owned());
        }
        if self.compiler.msvc_cl_version.trim().is_empty() {
            return Err("receipt missing compiler.msvc_cl_version".to_owned());
        }
        if self.crt.linkage != EXPECTED_CRT_LINKAGE {
            return Err(format!(
                "unsupported CRT linkage {:?}, expected {EXPECTED_CRT_LINKAGE:?}",
                self.crt.linkage
            ));
        }
        if !is_sha256_hex(&self.crt.ucrtbase_sha256) {
            return Err("receipt crt.ucrtbase_sha256 must be 64 lowercase hex chars".to_owned());
        }
        if !is_sha256_hex(&self.crt.vcruntime140_sha256) {
            return Err(
                "receipt crt.vcruntime140_sha256 must be 64 lowercase hex chars".to_owned(),
            );
        }
        if self.artifacts.is_empty() {
            return Err("receipt must record at least one artifact".to_owned());
        }
        for artifact in &self.artifacts {
            validate_relative_path(&artifact.relative_path)?;
            if !matches!(artifact.kind.as_str(), "dll" | "pyd" | "staticlib" | "exe") {
                return Err(format!(
                    "unsupported artifact kind {:?} for {}",
                    artifact.kind, artifact.relative_path
                ));
            }
            if !is_sha256_hex(&artifact.sha256) {
                return Err(format!(
                    "invalid artifact sha256 for {}",
                    artifact.relative_path
                ));
            }
            if matches!(artifact.kind.as_str(), "dll" | "pyd") && artifact.pe_machine != "x86_64" {
                return Err(format!(
                    "artifact {} declares pe_machine {:?}, expected \"x86_64\"",
                    artifact.relative_path, artifact.pe_machine
                ));
            }
        }
        Ok(())
    }

    /// Render a deterministic JSON receipt document.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        let _ = writeln!(out, "  \"schema\": {},", self.schema);
        let _ = writeln!(out, "  \"platform\": {},", json_escape(&self.platform));
        let _ = writeln!(
            out,
            "  \"target_triple\": {},",
            json_escape(&self.target_triple)
        );
        let _ = writeln!(
            out,
            "  \"candidate_version\": {},",
            json_escape(&self.candidate_version)
        );
        out.push_str("  \"compiler\": {\n");
        let _ = writeln!(
            out,
            "    \"rustc_version\": {},",
            json_escape(&self.compiler.rustc_version)
        );
        let _ = writeln!(
            out,
            "    \"msvc_cl_version\": {}",
            json_escape(&self.compiler.msvc_cl_version)
        );
        out.push_str("  },\n");
        out.push_str("  \"crt\": {\n");
        let _ = writeln!(out, "    \"linkage\": {},", json_escape(&self.crt.linkage));
        let _ = writeln!(
            out,
            "    \"ucrtbase_sha256\": {},",
            json_escape(&self.crt.ucrtbase_sha256)
        );
        let _ = writeln!(
            out,
            "    \"vcruntime140_sha256\": {}",
            json_escape(&self.crt.vcruntime140_sha256)
        );
        out.push_str("  },\n");
        out.push_str("  \"artifacts\": [\n");
        for (idx, artifact) in self.artifacts.iter().enumerate() {
            out.push_str("    {\n");
            let _ = writeln!(
                out,
                "      \"relative_path\": {},",
                json_escape(&artifact.relative_path)
            );
            let _ = writeln!(out, "      \"kind\": {},", json_escape(&artifact.kind));
            let _ = writeln!(out, "      \"size\": {},", artifact.size);
            let _ = writeln!(out, "      \"sha256\": {},", json_escape(&artifact.sha256));
            let _ = writeln!(
                out,
                "      \"pe_machine\": {}",
                json_escape(&artifact.pe_machine)
            );
            if idx + 1 < self.artifacts.len() {
                out.push_str("    },\n");
            } else {
                out.push_str("    }\n");
            }
        }
        out.push_str("  ]\n");
        out.push_str("}\n");
        out
    }
}

/// Verify an installed candidate directory against its provenance receipt and PE invariants.
pub fn verify_installed_candidate(
    root: &Path,
    receipt: &WindowsBridgeReceipt,
) -> Result<(), String> {
    receipt.validate_metadata()?;
    for artifact in &receipt.artifacts {
        let rel = validate_relative_path(&artifact.relative_path)?;
        let full = root.join(rel);
        let meta = fs::symlink_metadata(&full)
            .map_err(|err| format!("missing artifact {}: {err}", artifact.relative_path))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refused symlink artifact: {}",
                artifact.relative_path
            ));
        }
        if !meta.is_file() {
            return Err(format!(
                "artifact is not a regular file: {}",
                artifact.relative_path
            ));
        }
        if meta.len() != artifact.size {
            return Err(format!(
                "size mismatch for {}: found {}, expected {}",
                artifact.relative_path,
                meta.len(),
                artifact.size
            ));
        }
        let digest = sha256_file_hex(&full)?;
        if digest != artifact.sha256 {
            return Err(format!(
                "sha256 mismatch for {}: found {digest}, expected {}",
                artifact.relative_path, artifact.sha256
            ));
        }
        if matches!(artifact.kind.as_str(), "dll" | "pyd") {
            pe::validate_windows_x64_dll(&full)
                .map_err(|err| format!("PE check failed for {}: {err}", artifact.relative_path))?;
        }
    }
    Ok(())
}

/// Verify receipt/PE integrity, confirm every required core DLL is covered by the receipt,
/// AND directly admit the candidate's packaged DLLs at `root` (loading, ABI check, exports,
/// and clean handle release, immune to ambient `NARWHAL_*_CORE` overrides or dev-slot fallbacks).
pub fn verify_and_admit_installed_candidate(
    root: &Path,
    receipt: &WindowsBridgeReceipt,
) -> Result<(), String> {
    verify_installed_candidate(root, receipt)?;
    for core in &admission::REQUIRED {
        let file_name = admission::library_file(core.stem);
        let expected_rel = format!("narwhal3d/native/{file_name}");
        if !receipt
            .artifacts
            .iter()
            .any(|artifact| artifact.relative_path == expected_rel)
        {
            return Err(format!(
                "receipt omits required native core artifact: {expected_rel}"
            ));
        }
        #[cfg(windows)]
        {
            let packaged = root.join("narwhal3d").join("native").join(&file_name);
            admission::admit_path(core, &packaged).map_err(|err| {
                format!("required {} native core unavailable: {err}", core.component)
            })?;
        }
    }
    Ok(())
}

fn sibling_path(path: &Path, suffix: &str) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("candidate root has no parent: {}", path.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("candidate root has no directory name: {}", path.display()))?;
    let mut os = name.to_os_string();
    os.push(suffix);
    Ok(parent.join(os))
}

/// Transactionally upgrade `live_root` to `staged_root`.
///
/// The staged candidate is fully verified (receipt, SHA-256, PE headers, and on Windows real
/// `LoadLibraryExW` ABI admission + `FreeLibrary` teardown) BEFORE `live_root` is moved.
/// Any pre-existing `.rollback` backup is renamed aside to `.rollback.stale` before the swap
/// and deleted only after the new candidate is swapped in and re-verified; any failure refuses
/// or rolls back the upgrade while preserving both `live_root` and the older `.rollback` backup.
/// Returns the rollback backup path on success.
pub fn upgrade_candidate(
    live_root: &Path,
    staged_root: &Path,
    staged_receipt: &WindowsBridgeReceipt,
) -> Result<PathBuf, String> {
    upgrade_candidate_with_post_verify(
        live_root,
        staged_root,
        staged_receipt,
        verify_and_admit_installed_candidate,
    )
}

pub(crate) fn upgrade_candidate_with_post_verify<F>(
    live_root: &Path,
    staged_root: &Path,
    staged_receipt: &WindowsBridgeReceipt,
    post_verify: F,
) -> Result<PathBuf, String>
where
    F: FnOnce(&Path, &WindowsBridgeReceipt) -> Result<(), String>,
{
    // Gate 1: verify staged candidate before touching the live installation.
    verify_and_admit_installed_candidate(staged_root, staged_receipt)
        .map_err(|err| format!("upgrade refused before swap: {err}"))?;

    let rollback = sibling_path(live_root, ".rollback")?;
    let stale_rollback = sibling_path(live_root, ".rollback.stale")?;
    let mut has_stale_rollback = false;
    if rollback.exists() {
        if stale_rollback.exists() {
            fs::remove_dir_all(&stale_rollback)
                .map_err(|err| format!("cannot clear leftover stale rollback directory: {err}"))?;
        }
        fs::rename(&rollback, &stale_rollback)
            .map_err(|err| format!("cannot move stale rollback directory aside: {err}"))?;
        has_stale_rollback = true;
    }

    if let Err(err) = fs::rename(live_root, &rollback) {
        if has_stale_rollback {
            let _ = fs::rename(&stale_rollback, &rollback);
        }
        return Err(format!(
            "cannot move live candidate to rollback slot: {err}"
        ));
    }

    if let Err(err) = fs::rename(staged_root, live_root) {
        if fs::rename(&rollback, live_root).is_ok() && has_stale_rollback {
            let _ = fs::rename(&stale_rollback, &rollback);
        }
        return Err(format!("upgrade swap failed (restored live): {err}"));
    }

    // Gate 2: re-verify at the final installed path (including spaces/Unicode).
    if let Err(err) = post_verify(live_root, staged_receipt) {
        let failed = sibling_path(live_root, ".failed")?;
        let _ = fs::remove_dir_all(&failed);
        let restored =
            fs::rename(live_root, &failed).and_then(|_| fs::rename(&rollback, live_root));
        if let Err(restore_err) = restored {
            return Err(format!(
                "post-swap verification failed ({err}); ROLLBACK INCOMPLETE ({restore_err}); previous version kept at {}",
                rollback.display()
            ));
        }
        if has_stale_rollback {
            let _ = fs::rename(&stale_rollback, &rollback);
        }
        let _ = fs::remove_dir_all(&failed);
        return Err(format!(
            "post-swap verification failed (rolled back): {err}"
        ));
    }

    // Delete the older backup only after the new candidate is swapped in and verified.
    if has_stale_rollback {
        let _ = fs::remove_dir_all(&stale_rollback);
    }

    Ok(rollback)
}

/// Roll back `live_root` to `rollback_root` after verifying `rollback_root` against
/// `previous_receipt`.
pub fn rollback_candidate(
    live_root: &Path,
    rollback_root: &Path,
    previous_receipt: &WindowsBridgeReceipt,
) -> Result<(), String> {
    verify_and_admit_installed_candidate(rollback_root, previous_receipt)
        .map_err(|err| format!("rollback refused: backup invalid: {err}"))?;

    let discarded = sibling_path(live_root, ".discarded")?;
    if discarded.exists() {
        fs::remove_dir_all(&discarded)
            .map_err(|err| format!("cannot clear stale discarded directory: {err}"))?;
    }

    fs::rename(live_root, &discarded)
        .map_err(|err| format!("cannot move live candidate aside for rollback: {err}"))?;

    if let Err(err) = fs::rename(rollback_root, live_root) {
        let _ = fs::rename(&discarded, live_root);
        return Err(format!("rollback swap failed: {err}"));
    }

    if let Err(err) = verify_and_admit_installed_candidate(live_root, previous_receipt) {
        let failed = sibling_path(live_root, ".failed-rollback")?;
        let _ = fs::remove_dir_all(&failed);
        let restored =
            fs::rename(live_root, &failed).and_then(|_| fs::rename(&discarded, live_root));
        if let Err(restore_err) = restored {
            return Err(format!(
                "post-rollback verification failed ({err}); RESTORE INCOMPLETE ({restore_err}); prior live candidate kept at {}",
                discarded.display()
            ));
        }
        let _ = fs::remove_dir_all(&failed);
        return Err(format!(
            "post-rollback verification failed (restored prior live): {err}"
        ));
    }

    // Best-effort cleanup of the superseded candidate after verified rollback.
    let _ = fs::remove_dir_all(&discarded);
    Ok(())
}

/// FIPS 180-4 SHA-256 returning lowercase 64-character hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let bytes =
        fs::read(path).map_err(|err| format!("read failed for {}: {err}", path.display()))?;
    Ok(sha256_hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pe::{build_minimal_pe_fixture, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_I386};

    fn sample_receipt(rel_path: &str, bytes: &[u8]) -> WindowsBridgeReceipt {
        WindowsBridgeReceipt {
            schema: RECEIPT_SCHEMA,
            platform: WINDOWS_PLATFORM.to_owned(),
            target_triple: WINDOWS_TARGET_TRIPLE.to_owned(),
            candidate_version: "0.4.15-win-bridge.1".to_owned(),
            compiler: CompilerIdentity {
                rustc_version: "rustc 1.95.0 (59807616e 2026-04-14)".to_owned(),
                msvc_cl_version: "19.44.35207".to_owned(),
            },
            crt: CrtIdentity {
                linkage: EXPECTED_CRT_LINKAGE.to_owned(),
                ucrtbase_sha256: "a".repeat(64),
                vcruntime140_sha256: "b".repeat(64),
            },
            artifacts: vec![ArtifactRecord {
                relative_path: rel_path.to_owned(),
                kind: "dll".to_owned(),
                size: bytes.len() as u64,
                sha256: sha256_hex(bytes),
                pe_machine: "x86_64".to_owned(),
            }],
        }
    }

    #[test]
    fn sha256_matches_nist_test_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn receipt_verifies_valid_pe_and_refuses_tampering_and_wrong_crt() {
        let dir = crate::fixtures::scratch("receipt-unit");
        let dll_bytes = build_minimal_pe_fixture(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &["kernel32.dll", "vcruntime140.dll"],
        );
        let rel = "narwhal3d/native/test_bridge.dll";
        let full = dir.join("narwhal3d").join("native").join("test_bridge.dll");
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, &dll_bytes).unwrap();

        let receipt = sample_receipt(rel, &dll_bytes);
        verify_installed_candidate(&dir, &receipt).unwrap();
        let json = receipt.to_json();
        assert!(json.contains("\"target_triple\": \"x86_64-pc-windows-msvc\""));
        assert!(json.contains("\"linkage\": \"dynamic-release (/MD)\""));

        // Refuse debug CRT metadata
        let mut bad_crt = receipt.clone();
        bad_crt.crt.linkage = "dynamic-debug (/MDd)".to_owned();
        let err = verify_installed_candidate(&dir, &bad_crt).unwrap_err();
        assert!(err.contains("CRT linkage"), "{err}");

        // Refuse path traversal
        let mut traversal = receipt.clone();
        traversal.artifacts[0].relative_path = "../escape.dll".to_owned();
        let err = verify_installed_candidate(&dir, &traversal).unwrap_err();
        assert!(err.contains("forbidden segment"), "{err}");

        // Refuse wrong-arch PE even if its hash matches the receipt
        let x86_bytes = build_minimal_pe_fixture(IMAGE_FILE_MACHINE_I386, true, &["kernel32.dll"]);
        fs::write(&full, &x86_bytes).unwrap();
        let x86_receipt = sample_receipt(rel, &x86_bytes);
        let err = verify_installed_candidate(&dir, &x86_receipt).unwrap_err();
        assert!(err.contains("wrong architecture"), "{err}");

        fs::remove_dir_all(dir).unwrap();
    }
}
