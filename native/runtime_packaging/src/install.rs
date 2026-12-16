// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated installed-candidate lifecycle: install, smoke-qualification, interrupted/missing
//! artifact refusal, atomic upgrade with rollback, and clean managed-only uninstall (#236).
//!
//! Operates strictly inside a caller-supplied disposable prefix and never touches an owner
//! application or published release.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::canonical::{parse_json_object, to_canonical_json, JsonValue};
use crate::provenance::{
    render_snapshot_sdk_marker, verify_binary_markers, verify_build_record, verify_runtime_exports,
    verify_snapshot_sdk_marker, BuildRecord, ExpectedIdentity, PackagingError,
    FORBIDDEN_DEV_MARKERS, SNAPSHOT_SDK_MODULE_RELPATH,
};
use crate::sha256::{sha256_file, sha256_hex};

pub const INSTALL_STATE_FILE: &str = ".narwhal3d-install-state.json";
pub const RUNTIME_PROVENANCE_FILE: &str = ".narwhal3d-native-runtime.json";
pub const SDK_MARKER_FILE: &str = ".narwhal-sdk-source.json";
const CURRENT_DIR: &str = "current";
const STAGING_DIR: &str = ".staging";
const BACKUP_DIR: &str = ".backup";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidatePayload<'a> {
    pub record: BuildRecord,
    pub runtime_binary: &'a [u8],
    pub snapshot_sdk_module: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReceipt {
    pub candidate_version: String,
    pub build_record_sha256: String,
    pub runtime_binary_sha256: String,
    pub snapshot_sdk_module_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeReceipt {
    pub previous_version: String,
    pub candidate_version: String,
    pub build_record_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallReceipt {
    pub removed_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeReport {
    pub candidate_version: String,
    pub source_revision: String,
    pub patch_aggregate_sha256: String,
    pub runtime_binary_sha256: String,
    pub snapshot_sdk_module_sha256: String,
    pub host_core_abi_version: u32,
    pub verified_marker_count: usize,
    pub verified_symbol_count: usize,
    /// Entry points found in the installed executable's dynamic symbol table.
    pub verified_export_count: usize,
    pub snapshot_sdk_runtime_qualified: bool,
    pub qualification_scope: &'static str,
}

fn ensure_not_symlink(path: &Path, label: &str) -> Result<(), PackagingError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(PackagingError::UnsafePath(format!(
                "{label} must not be a symlink: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn verify_tree_no_symlinks(dir: &Path) -> Result<(), PackagingError> {
    ensure_not_symlink(dir, "directory")?;
    let entries = fs::read_dir(dir)
        .map_err(|e| PackagingError::Io(format!("cannot read {}: {e}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| PackagingError::Io(e.to_string()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| PackagingError::Io(format!("cannot stat {}: {e}", path.display())))?;
        if meta.file_type().is_symlink() {
            return Err(PackagingError::UnsafePath(format!(
                "symlink disallowed inside installed candidate: {}",
                path.display()
            )));
        }
        if meta.file_type().is_dir() {
            verify_tree_no_symlinks(&path)?;
        }
    }
    Ok(())
}

fn write_install_state(root: &Path, phase: &str, version: &str) -> Result<(), PackagingError> {
    let mut map = BTreeMap::new();
    map.insert("schema".into(), JsonValue::Int(1));
    map.insert("phase".into(), JsonValue::Str(phase.into()));
    map.insert("candidate_version".into(), JsonValue::Str(version.into()));
    let content = to_canonical_json(&JsonValue::Object(map));
    let tmp = root.join(".narwhal3d-install-state.json.tmp");
    let final_path = root.join(INSTALL_STATE_FILE);
    fs::write(&tmp, content.as_bytes())
        .map_err(|e| PackagingError::Io(format!("cannot write install state tmp: {e}")))?;
    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&tmp, &final_path)
        .map_err(|e| PackagingError::Io(format!("cannot commit install state: {e}")))?;
    Ok(())
}

fn read_install_state(root: &Path) -> Result<(String, String), PackagingError> {
    let state_path = root.join(INSTALL_STATE_FILE);
    ensure_not_symlink(&state_path, INSTALL_STATE_FILE)?;
    if !state_path.is_file() {
        return Err(PackagingError::AbsentArtifact(
            "install state file is absent".into(),
        ));
    }
    let text = fs::read_to_string(&state_path)
        .map_err(|e| PackagingError::Io(format!("cannot read install state: {e}")))?;
    let obj = parse_json_object(&text).map_err(PackagingError::MalformedRecord)?;
    if obj.get("schema").and_then(JsonValue::as_u64) != Some(1) {
        return Err(PackagingError::MalformedRecord(
            "install state schema must be 1".into(),
        ));
    }
    let phase = obj
        .get("phase")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| PackagingError::MalformedRecord("install state missing phase".into()))?
        .to_owned();
    let version = obj
        .get("candidate_version")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| {
            PackagingError::MalformedRecord("install state missing candidate_version".into())
        })?
        .to_owned();
    Ok((phase, version))
}

fn validate_payload_before_staging(
    payload: &CandidatePayload<'_>,
    expected: &ExpectedIdentity,
) -> Result<(), PackagingError> {
    verify_build_record(&payload.record, expected)?;
    verify_binary_markers(payload.runtime_binary)?;
    let actual_bin_sha = sha256_hex(payload.runtime_binary);
    if actual_bin_sha != payload.record.runtime_binary_sha256 {
        return Err(PackagingError::HashMismatch {
            artifact: "bin/blender".into(),
            expected: payload.record.runtime_binary_sha256.clone(),
            actual: actual_bin_sha,
        });
    }
    if payload.runtime_binary.len() as u64 != payload.record.runtime_binary_size {
        return Err(PackagingError::MalformedRecord(
            "runtime_binary_size does not match payload bytes".into(),
        ));
    }
    verify_runtime_exports(payload.runtime_binary)?;
    if payload.snapshot_sdk_module.is_empty() {
        return Err(PackagingError::MissingArtifact(
            "snapshot SDK module payload is empty".into(),
        ));
    }
    let actual_sdk_sha = sha256_hex(payload.snapshot_sdk_module);
    if actual_sdk_sha != expected.snapshot_pins.module_sha256 {
        return Err(PackagingError::HashMismatch {
            artifact: SNAPSHOT_SDK_MODULE_RELPATH.into(),
            expected: expected.snapshot_pins.module_sha256.clone(),
            actual: actual_sdk_sha,
        });
    }
    Ok(())
}

/// The staged runtime must be launchable: `fs::write` creates files 0644 under the usual
/// umask, so the runtime binary is explicitly made executable (owner/group/other x).
#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), PackagingError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)
        .map_err(|e| PackagingError::Io(format!("cannot stat staged runtime binary: {e}")))?
        .permissions();
    perms.set_mode(perms.mode() | 0o755);
    fs::set_permissions(path, perms)
        .map_err(|e| PackagingError::Io(format!("cannot mark runtime binary executable: {e}")))
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), PackagingError> {
    Ok(())
}

fn stage_payload(
    staging_dir: &Path,
    payload: &CandidatePayload<'_>,
    expected: &ExpectedIdentity,
) -> Result<(), PackagingError> {
    let bin_dir = staging_dir.join("bin");
    let sdk_dir = staging_dir.join("sdk");
    let sdk_mod_path = sdk_dir.join(SNAPSHOT_SDK_MODULE_RELPATH);
    if let Some(parent) = sdk_mod_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| PackagingError::Io(format!("cannot create staging sdk dir: {e}")))?;
    }
    fs::create_dir_all(&bin_dir)
        .map_err(|e| PackagingError::Io(format!("cannot create staging bin dir: {e}")))?;

    let bin_path = bin_dir.join("blender");
    fs::write(&bin_path, payload.runtime_binary)
        .map_err(|e| PackagingError::Io(format!("cannot stage runtime binary: {e}")))?;
    set_executable(&bin_path)?;
    fs::write(
        staging_dir.join(RUNTIME_PROVENANCE_FILE),
        payload.record.to_canonical_json().as_bytes(),
    )
    .map_err(|e| PackagingError::Io(format!("cannot stage runtime provenance: {e}")))?;
    fs::write(&sdk_mod_path, payload.snapshot_sdk_module)
        .map_err(|e| PackagingError::Io(format!("cannot stage snapshot SDK module: {e}")))?;
    fs::write(
        sdk_dir.join(SDK_MARKER_FILE),
        render_snapshot_sdk_marker(&expected.snapshot_pins).as_bytes(),
    )
    .map_err(|e| PackagingError::Io(format!("cannot stage snapshot SDK marker: {e}")))?;

    Ok(())
}

pub fn install_candidate(
    root: &Path,
    payload: &CandidatePayload<'_>,
    expected: &ExpectedIdentity,
) -> Result<InstallReceipt, PackagingError> {
    ensure_not_symlink(root, "install root")?;
    let current = root.join(CURRENT_DIR);
    let staging = root.join(STAGING_DIR);
    let backup = root.join(BACKUP_DIR);
    let state_file = root.join(INSTALL_STATE_FILE);

    if staging.exists() || backup.exists() {
        return Err(PackagingError::InterruptedArtifact(
            "leftover staging or backup directory found; refusing dirty install root".into(),
        ));
    }
    if current.exists() || state_file.exists() {
        return Err(PackagingError::IncompatibleArtifact(
            "install root already contains a candidate; use upgrade_candidate instead".into(),
        ));
    }

    validate_payload_before_staging(payload, expected)?;

    fs::create_dir_all(root)
        .map_err(|e| PackagingError::Io(format!("cannot create install root: {e}")))?;
    write_install_state(root, "staging", &payload.record.candidate_version)?;

    if let Err(err) = stage_payload(&staging, payload, expected) {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    if let Err(e) = fs::rename(&staging, &current) {
        let _ = fs::remove_dir_all(&staging);
        return Err(PackagingError::Io(format!(
            "cannot promote staged candidate: {e}"
        )));
    }
    write_install_state(root, "committed", &payload.record.candidate_version)?;

    Ok(InstallReceipt {
        candidate_version: payload.record.candidate_version.clone(),
        build_record_sha256: payload.record.canonical_sha256(),
        runtime_binary_sha256: payload.record.runtime_binary_sha256.clone(),
        snapshot_sdk_module_sha256: payload.record.snapshot_sdk_module_sha256.clone(),
    })
}

pub fn qualify_installed_candidate(
    root: &Path,
    expected: &ExpectedIdentity,
) -> Result<SmokeReport, PackagingError> {
    ensure_not_symlink(root, "install root")?;
    if !root.exists() {
        return Err(PackagingError::AbsentArtifact(format!(
            "install root does not exist: {}",
            root.display()
        )));
    }
    if !root.is_dir() {
        return Err(PackagingError::IncompatibleArtifact(
            "install root is not a directory".into(),
        ));
    }

    let staging = root.join(STAGING_DIR);
    let backup = root.join(BACKUP_DIR);
    if staging.exists() || backup.exists() {
        return Err(PackagingError::InterruptedArtifact(
            "incomplete staging or backup directory present in install root".into(),
        ));
    }

    let (phase, state_version) = read_install_state(root)?;
    if phase != "committed" {
        return Err(PackagingError::InterruptedArtifact(format!(
            "install state phase is {phase:?}, expected \"committed\""
        )));
    }

    let current = root.join(CURRENT_DIR);
    if !current.is_dir() {
        return Err(PackagingError::AbsentArtifact(
            "installed current/ directory is absent".into(),
        ));
    }
    qualify_tree(&current, &state_version, expected)
}

/// Smoke-qualify one installed tree against the expected identity and the version the
/// install state records for it. Used for committed installs and, before the backup is
/// discarded, for a freshly promoted upgrade.
fn qualify_tree(
    current: &Path,
    state_version: &str,
    expected: &ExpectedIdentity,
) -> Result<SmokeReport, PackagingError> {
    verify_tree_no_symlinks(current)?;

    for &dev_marker in &FORBIDDEN_DEV_MARKERS {
        if current.join(dev_marker).exists() {
            return Err(PackagingError::IncompatibleArtifact(format!(
                "official development runtime marker is forbidden: {dev_marker}"
            )));
        }
    }

    let prov_path = current.join(RUNTIME_PROVENANCE_FILE);
    if !prov_path.is_file() {
        return Err(PackagingError::MissingArtifact(
            RUNTIME_PROVENANCE_FILE.into(),
        ));
    }
    let prov_text = fs::read_to_string(&prov_path)
        .map_err(|e| PackagingError::Io(format!("cannot read {RUNTIME_PROVENANCE_FILE}: {e}")))?;
    let record = BuildRecord::from_json(&prov_text)?;
    verify_build_record(&record, expected)?;
    if record.candidate_version != state_version {
        return Err(PackagingError::InterruptedArtifact(format!(
            "install state version {state_version} disagrees with provenance version {}",
            record.candidate_version
        )));
    }

    let bin_path = current.join("bin").join("blender");
    if !bin_path.is_file() {
        return Err(PackagingError::MissingArtifact("bin/blender".into()));
    }
    let bin_bytes = fs::read(&bin_path)
        .map_err(|e| PackagingError::Io(format!("cannot read bin/blender: {e}")))?;
    let verified_markers = verify_binary_markers(&bin_bytes)?;
    let bin_sha = sha256_hex(&bin_bytes);
    if bin_sha != record.runtime_binary_sha256 {
        return Err(PackagingError::HashMismatch {
            artifact: "bin/blender".into(),
            expected: record.runtime_binary_sha256.clone(),
            actual: bin_sha,
        });
    }
    if bin_bytes.len() as u64 != record.runtime_binary_size {
        return Err(PackagingError::HashMismatch {
            artifact: "bin/blender (size)".into(),
            expected: record.runtime_binary_size.to_string(),
            actual: bin_bytes.len().to_string(),
        });
    }
    let verified_export_count = verify_runtime_exports(&bin_bytes)?;

    let sdk_dir = current.join("sdk");
    let sdk_marker_path = sdk_dir.join(SDK_MARKER_FILE);
    if !sdk_marker_path.is_file() {
        return Err(PackagingError::MissingArtifact(format!(
            "sdk/{SDK_MARKER_FILE}"
        )));
    }
    let sdk_marker_text = fs::read_to_string(&sdk_marker_path)
        .map_err(|e| PackagingError::Io(format!("cannot read sdk marker: {e}")))?;
    verify_snapshot_sdk_marker(&sdk_marker_text, &expected.snapshot_pins)?;

    let sdk_mod_path = sdk_dir.join(SNAPSHOT_SDK_MODULE_RELPATH);
    if !sdk_mod_path.is_file() {
        return Err(PackagingError::MissingArtifact(
            SNAPSHOT_SDK_MODULE_RELPATH.into(),
        ));
    }
    let sdk_mod_sha = sha256_file(&sdk_mod_path)
        .map_err(|e| PackagingError::Io(format!("cannot hash snapshot SDK module: {e}")))?;
    if sdk_mod_sha != expected.snapshot_pins.module_sha256 {
        return Err(PackagingError::HashMismatch {
            artifact: SNAPSHOT_SDK_MODULE_RELPATH.into(),
            expected: expected.snapshot_pins.module_sha256.clone(),
            actual: sdk_mod_sha,
        });
    }

    let qualification_scope = if cfg!(target_os = "linux") {
        "linux-offline-contract"
    } else {
        "windows-offline-contract-only"
    };

    Ok(SmokeReport {
        candidate_version: record.candidate_version,
        source_revision: record.source_revision,
        patch_aggregate_sha256: record.patch_aggregate_sha256,
        runtime_binary_sha256: bin_sha,
        snapshot_sdk_module_sha256: sdk_mod_sha,
        host_core_abi_version: record.host_core_abi_version,
        verified_marker_count: verified_markers.len(),
        verified_symbol_count: record.symbol_manifest.len(),
        verified_export_count,
        snapshot_sdk_runtime_qualified: record.snapshot_sdk_runtime_qualified,
        qualification_scope,
    })
}

pub fn upgrade_candidate(
    root: &Path,
    payload: &CandidatePayload<'_>,
    expected: &ExpectedIdentity,
) -> Result<UpgradeReceipt, PackagingError> {
    upgrade_candidate_with_hook(root, payload, expected, |_| {})
}

/// `upgrade_candidate` with a hook that runs on the promoted tree before qualification.
/// Production passes a no-op; tests use it to make post-promotion qualification fail and
/// prove the previous install is restored from `.backup`.
#[doc(hidden)]
pub fn upgrade_candidate_with_hook(
    root: &Path,
    payload: &CandidatePayload<'_>,
    expected: &ExpectedIdentity,
    after_promote: impl FnOnce(&Path),
) -> Result<UpgradeReceipt, PackagingError> {
    ensure_not_symlink(root, "install root")?;
    let current = root.join(CURRENT_DIR);
    let staging = root.join(STAGING_DIR);
    let backup = root.join(BACKUP_DIR);

    if staging.exists() || backup.exists() {
        return Err(PackagingError::InterruptedArtifact(
            "cannot upgrade over an interrupted install/upgrade".into(),
        ));
    }
    let (phase, previous_version) = read_install_state(root)?;
    if phase != "committed" || !current.is_dir() {
        return Err(PackagingError::InterruptedArtifact(
            "cannot upgrade without a committed existing installation".into(),
        ));
    }
    if previous_version == payload.record.candidate_version {
        return Err(PackagingError::IncompatibleArtifact(format!(
            "upgrade target version {} equals currently installed version",
            previous_version
        )));
    }

    // Validate the new payload completely BEFORE modifying `current/`.
    validate_payload_before_staging(payload, expected)?;

    write_install_state(root, "upgrading", &payload.record.candidate_version)?;
    if let Err(err) = stage_payload(&staging, payload, expected) {
        let _ = fs::remove_dir_all(&staging);
        let _ = write_install_state(root, "committed", &previous_version);
        return Err(err);
    }

    if let Err(e) = fs::rename(&current, &backup) {
        let _ = fs::remove_dir_all(&staging);
        let _ = write_install_state(root, "committed", &previous_version);
        return Err(PackagingError::Io(format!(
            "cannot move current install to backup: {e}"
        )));
    }

    if let Err(e) = fs::rename(&staging, &current) {
        let _ = fs::rename(&backup, &current);
        let _ = fs::remove_dir_all(&staging);
        let _ = write_install_state(root, "committed", &previous_version);
        return Err(PackagingError::Io(format!(
            "cannot promote staged upgrade: {e}"
        )));
    }
    after_promote(&current);

    // Qualify the promoted tree while `.backup` still holds the previous install. On
    // failure the previous install is restored and stays committed.
    if let Err(err) = qualify_tree(&current, &payload.record.candidate_version, expected) {
        let _ = fs::rename(&current, &staging);
        if let Err(e) = fs::rename(&backup, &current) {
            return Err(PackagingError::Io(format!(
                "upgrade failed qualification ({err}) and the previous install could not be restored: {e}"
            )));
        }
        let _ = fs::remove_dir_all(&staging);
        write_install_state(root, "committed", &previous_version)?;
        return Err(err);
    }

    // Discard the backup and commit state only after the new tree qualified.
    write_install_state(root, "committed", &payload.record.candidate_version)?;
    if let Err(e) = fs::remove_dir_all(&backup) {
        return Err(PackagingError::Io(format!(
            "upgrade qualified but failed to remove backup directory: {e}"
        )));
    }

    Ok(UpgradeReceipt {
        previous_version,
        candidate_version: payload.record.candidate_version.clone(),
        build_record_sha256: payload.record.canonical_sha256(),
    })
}

pub fn uninstall_candidate(root: &Path) -> Result<UninstallReceipt, PackagingError> {
    ensure_not_symlink(root, "install root")?;
    if !root.exists() {
        return Err(PackagingError::AbsentArtifact(format!(
            "install root does not exist: {}",
            root.display()
        )));
    }
    // Refuse unmanaged directories so uninstall can never delete arbitrary user files.
    let (_phase, version) = read_install_state(root)?;

    for dir_name in [CURRENT_DIR, STAGING_DIR, BACKUP_DIR] {
        let path = root.join(dir_name);
        ensure_not_symlink(&path, dir_name)?;
        if path.exists() {
            fs::remove_dir_all(&path)
                .map_err(|e| PackagingError::Io(format!("cannot remove {dir_name}: {e}")))?;
        }
    }

    let state_path = root.join(INSTALL_STATE_FILE);
    if state_path.exists() {
        fs::remove_file(&state_path)
            .map_err(|e| PackagingError::Io(format!("cannot remove install state: {e}")))?;
    }

    Ok(UninstallReceipt {
        removed_version: version,
    })
}
