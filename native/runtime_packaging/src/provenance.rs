// SPDX-License-Identifier: GPL-3.0-or-later
//! Reproducible Linux host-bridge build provenance, symbol-manifest, and snapshot-SDK
//! pin verification (#236).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;

use crate::canonical::{parse_json_object, to_canonical_json, JsonValue};
use crate::sha256::{sha256_file, sha256_hex, Sha256};

pub const BUILD_RECORD_SCHEMA: u64 = 1;
pub const PRODUCT: &str = "Narwhal 3D";
pub const PLATFORM: &str = "linux-x86_64";
pub const RUNTIME_FLAVOR: &str = "native-narwhal-runtime";
pub const BLENDER_VERSION: &str = "5.2.2";
pub const BLENDER_SOURCE_COMMIT: &str = "d13f752e3b9c4f8c261cda552b1021f8bcc0382c";
pub const HOST_CORE_ABI_VERSION: u32 = narwhal_host_core::VERSION;
pub const SNAPSHOT_SDK_SCHEMA: u64 = 1;
pub const SNAPSHOT_SDK_SOURCE: &str = "local-built-snapshot";
pub const SNAPSHOT_SDK_EXPORT: &str = "narwhal_rhino3dm_document_snapshot_v1";
pub const SNAPSHOT_SDK_MODULE_RELPATH: &str = "rhino3dm/_rhino3dm.cpython-313-x86_64-linux-gnu.so";

pub const FORBIDDEN_DEV_MARKERS: [&str; 2] =
    [".narwhal3d-runtime.json", ".narwhal3d-artifact.json"];

/// Binary markers embedded in the patched Linux runtime executable (matches
/// `scripts/build_blender_linux.sh`, `scripts/assemble_linux_release.py`, and
/// `scripts/verify_linux_release.py`).
pub const REQUIRED_RUNTIME_MARKERS: [&str; 9] = [
    " - Narwhal 3D",
    "NARWHAL3D_DEFER_FIRST_PRESENT",
    "NARWHAL3D_STATUSBAR_HEIGHT",
    "NARWHAL_HOST_CORE_PILOT_V1",
    "NARWHAL_NATIVE_PAINTER_V1",
    "NARWHAL_NATIVE_STARTUP_V1",
    "Narwhal 3D quit",
    "RNA_WINDOW_DRAW_HANDLE",
    "narwhal_defer_close",
];

/// Sorted C ABI symbols declared in `native/host_core/include/host_core.h`.
pub const REQUIRED_HOST_CORE_SYMBOLS: [&str; 51] = [
    "nh_callback_register",
    "nh_callback_unregister",
    "nh_dispatch",
    "nh_document_create",
    "nh_document_invalidate",
    "nh_input_capture",
    "nh_input_dispatch",
    "nh_input_register",
    "nh_input_release",
    "nh_input_unregister",
    "nh_object_create",
    "nh_object_invalidate",
    "nh_redraw_dispatch",
    "nh_redraw_request",
    "nh_scene_app_collection",
    "nh_scene_append_material",
    "nh_scene_collection_check",
    "nh_scene_data_new",
    "nh_scene_data_new_check",
    "nh_scene_data_remove",
    "nh_scene_data_remove_check",
    "nh_scene_frame_uv",
    "nh_scene_material_check",
    "nh_scene_mesh_check",
    "nh_scene_object_new",
    "nh_scene_object_new_check",
    "nh_scene_polylines",
    "nh_scene_polylines_check",
    "nh_scene_property_check",
    "nh_scene_publish_mesh",
    "nh_scene_remove",
    "nh_scene_remove_check",
    "nh_scene_render",
    "nh_scene_render_check",
    "nh_scene_rna_check",
    "nh_scene_rna_set",
    "nh_scene_select",
    "nh_scene_select_check",
    "nh_scene_set_properties",
    "nh_session_create",
    "nh_session_destroy",
    "nh_startup_commit",
    "nh_startup_profile",
    "nh_task_cancel",
    "nh_task_poll",
    "nh_task_release",
    "nh_task_submit",
    "nh_tasks_close",
    "nh_tasks_pump",
    "nh_window_create",
    "nh_window_invalidate",
];

/// Functions the patched Linux executable exports by name, sorted: the scene-publication entry
/// points and the two service registrations in `blender_patches/apply_host_core.rs`. The other
/// `REQUIRED_HOST_CORE_SYMBOLS` are linked into the executable but are not exported.
pub const REQUIRED_RUNTIME_EXPORTS: [&str; 18] = [
    "narwhal_host_core_input_capture",
    "narwhal_host_core_input_register",
    "narwhal_host_core_input_release",
    "narwhal_host_core_input_unregister",
    "narwhal_host_core_service_register",
    "narwhal_host_core_service_unregister",
    "nh_scene_app_collection",
    "nh_scene_append_material",
    "nh_scene_data_new",
    "nh_scene_data_remove",
    "nh_scene_object_new",
    "nh_scene_polylines",
    "nh_scene_publish_mesh",
    "nh_scene_remove",
    "nh_scene_render",
    "nh_scene_rna_set",
    "nh_scene_select",
    "nh_scene_set_properties",
];

/// Authoritative sorted patch/host-core inputs hashed by `scripts/build_blender_linux.sh`,
/// `scripts/assemble_linux_release.py`, and `scripts/verify_linux_release.py`.
pub const REQUIRED_PATCH_INPUTS: [&str; 46] = [
    "blender_patches/apply_app_drawn.py",
    "blender_patches/apply_deferred_first_present.py",
    "blender_patches/apply_host_core.rs",
    "blender_patches/apply_narwhal3d_branding.py",
    "blender_patches/apply_native_painter.rs",
    "blender_patches/apply_native_startup.rs",
    "blender_patches/apply_preclose.rs",
    "blender_patches/apply_statusbar_height.rs",
    "blender_patches/apply_window_overlay.rs",
    "blender_patches/boundary_wire_patcher.rs",
    "blender_patches/narwhal3d_app_icon.svg",
    "blender_patches/narwhal3d_window_icons.json",
    "blender_patches/native_painter/WM_narwhal_painter.hh",
    "blender_patches/native_painter/bpy_narwhal_painter.cc",
    "blender_patches/native_painter/bpy_narwhal_painter.hh",
    "blender_patches/native_painter/wm_narwhal_painter.cc",
    "native/host_core/.gitignore",
    "native/host_core/Cargo.lock",
    "native/host_core/Cargo.toml",
    "native/host_core/README.md",
    "native/host_core/host/README.md",
    "native/host_core/host/WM_narwhal_host_core.hh",
    "native/host_core/host/WM_narwhal_startup.hh",
    "native/host_core/host/test_support/BKE_context.hh",
    "native/host_core/host/test_support/BLI_threads.h",
    "native/host_core/host/test_support/DNA_windowmanager_types.h",
    "native/host_core/host/test_support/WM_api.hh",
    "native/host_core/host/test_support/WM_types.hh",
    "native/host_core/host/test_support/witness.cc",
    "native/host_core/host/tests.rs",
    "native/host_core/host/wm_narwhal_host_core.cc",
    "native/host_core/host/wm_narwhal_scene.cc",
    "native/host_core/host/wm_narwhal_startup.cc",
    "native/host_core/include/host_core.h",
    "native/host_core/src/input.rs",
    "native/host_core/src/lib.rs",
    "native/host_core/src/scene.rs",
    "native/host_core/src/scheduler.rs",
    "native/host_core/src/services.rs",
    "native/host_core/src/startup.rs",
    "native/host_core/tests/abi.c",
    "native/host_core/tests/input.rs",
    "native/host_core/tests/scene.rs",
    "native/host_core/tests/scheduler.rs",
    "native/host_core/tests/services.rs",
    "native/host_core/tests/startup.rs",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackagingError {
    AbsentArtifact(String),
    MissingArtifact(String),
    InterruptedArtifact(String),
    IncompatibleArtifact(String),
    AbiMismatch {
        expected: u32,
        actual: u32,
    },
    ProvenanceMismatch(String),
    HashMismatch {
        artifact: String,
        expected: String,
        actual: String,
    },
    SnapshotSdkDrift(String),
    UnsafePath(String),
    MalformedRecord(String),
    Io(String),
}

impl fmt::Display for PackagingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AbsentArtifact(msg) => write!(f, "absent native artifact: {msg}"),
            Self::MissingArtifact(msg) => write!(f, "missing native artifact: {msg}"),
            Self::InterruptedArtifact(msg) => write!(f, "interrupted native artifact: {msg}"),
            Self::IncompatibleArtifact(msg) => write!(f, "incompatible native artifact: {msg}"),
            Self::AbiMismatch { expected, actual } => {
                write!(
                    f,
                    "host-core ABI mismatch: expected {expected}, got {actual}"
                )
            }
            Self::ProvenanceMismatch(msg) => write!(f, "provenance mismatch: {msg}"),
            Self::HashMismatch {
                artifact,
                expected,
                actual,
            } => write!(
                f,
                "SHA-256 mismatch for {artifact}: expected {expected}, got {actual}"
            ),
            Self::SnapshotSdkDrift(msg) => write!(f, "snapshot SDK drift: {msg}"),
            Self::UnsafePath(msg) => write!(f, "unsafe path: {msg}"),
            Self::MalformedRecord(msg) => write!(f, "malformed record: {msg}"),
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
        }
    }
}

impl std::error::Error for PackagingError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchInputDigest {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchProvenance {
    pub inputs: Vec<PatchInputDigest>,
    pub aggregate_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotSdkPins {
    pub wheel: String,
    pub wheel_sha256: String,
    pub module: String,
    pub module_sha256: String,
    pub receipt_sha256: String,
    pub export: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedIdentity {
    pub candidate_version: String,
    pub source_revision: String,
    pub build_source_date_epoch: u64,
    pub patch_aggregate_sha256: String,
    pub snapshot_pins: SnapshotSdkPins,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRecord {
    pub schema: u64,
    pub product: String,
    pub platform: String,
    pub runtime_flavor: String,
    pub blender_version: String,
    pub blender_source_commit: String,
    pub candidate_version: String,
    pub source_revision: String,
    pub build_source_date_epoch: u64,
    pub patch_aggregate_sha256: String,
    pub host_core_abi_version: u32,
    pub runtime_binary_sha256: String,
    pub runtime_binary_size: u64,
    pub snapshot_sdk_wheel_sha256: String,
    pub snapshot_sdk_module_sha256: String,
    pub snapshot_sdk_receipt_sha256: String,
    pub snapshot_sdk_runtime_qualified: bool,
    pub runtime_markers: Vec<String>,
    pub symbol_manifest: Vec<String>,
}

pub fn is_valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_valid_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if version.contains("..") {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn compute_patch_provenance(source_root: &Path) -> Result<PatchProvenance, PackagingError> {
    let mut inputs = Vec::with_capacity(REQUIRED_PATCH_INPUTS.len());
    let mut aggregate = Sha256::new();

    for &rel in &REQUIRED_PATCH_INPUTS {
        let full = source_root.join(rel);
        let meta = fs::symlink_metadata(&full)
            .map_err(|_| PackagingError::MissingArtifact(format!("patch input {rel}")))?;
        if meta.file_type().is_symlink() {
            return Err(PackagingError::UnsafePath(format!(
                "patch input must not be a symlink: {rel}"
            )));
        }
        if !meta.file_type().is_file() {
            return Err(PackagingError::MissingArtifact(format!(
                "patch input is not a regular file: {rel}"
            )));
        }
        let digest = sha256_file(&full)
            .map_err(|e| PackagingError::Io(format!("cannot hash {rel}: {e}")))?;
        aggregate.update(rel.as_bytes());
        aggregate.update(&[0u8]);
        aggregate.update(digest.as_bytes());
        aggregate.update(b"\n");
        inputs.push(PatchInputDigest {
            path: rel.to_owned(),
            sha256: digest,
        });
    }

    Ok(PatchProvenance {
        inputs,
        aggregate_sha256: crate::sha256::hex(&aggregate.finalize()),
    })
}

pub fn load_snapshot_sdk_pins(path: &Path) -> Result<SnapshotSdkPins, PackagingError> {
    let meta = fs::symlink_metadata(path).map_err(|_| {
        PackagingError::MissingArtifact(format!("snapshot SDK pins {}", path.display()))
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(PackagingError::UnsafePath(format!(
            "snapshot SDK pins must be a regular file: {}",
            path.display()
        )));
    }
    let text = fs::read_to_string(path)
        .map_err(|e| PackagingError::Io(format!("cannot read snapshot SDK pins: {e}")))?;
    let obj = parse_json_object(&text).map_err(PackagingError::MalformedRecord)?;

    if obj.get("schema").and_then(JsonValue::as_u64) != Some(SNAPSHOT_SDK_SCHEMA) {
        return Err(PackagingError::SnapshotSdkDrift("schema must be 1".into()));
    }
    if obj.get("platform").and_then(JsonValue::as_str) != Some(PLATFORM) {
        return Err(PackagingError::SnapshotSdkDrift(
            "platform must be linux-x86_64".into(),
        ));
    }
    if obj.get("abi").and_then(JsonValue::as_str) != Some("cp313") {
        return Err(PackagingError::SnapshotSdkDrift("abi must be cp313".into()));
    }

    let get_str = |key: &str| -> Result<String, PackagingError> {
        obj.get(key)
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
            .ok_or_else(|| PackagingError::SnapshotSdkDrift(format!("missing string field {key}")))
    };

    let wheel = get_str("wheel")?;
    let wheel_sha256 = get_str("wheel_sha256")?;
    let module = get_str("module")?;
    let module_sha256 = get_str("module_sha256")?;
    let receipt_sha256 = get_str("receipt_sha256")?;
    let export = get_str("export")?;

    for (label, digest) in [
        ("wheel_sha256", &wheel_sha256),
        ("module_sha256", &module_sha256),
        ("receipt_sha256", &receipt_sha256),
    ] {
        if !is_valid_hex(digest, 64) {
            return Err(PackagingError::SnapshotSdkDrift(format!("invalid {label}")));
        }
    }
    if module != SNAPSHOT_SDK_MODULE_RELPATH {
        return Err(PackagingError::SnapshotSdkDrift(format!(
            "unexpected snapshot module path: {module}"
        )));
    }
    if export != SNAPSHOT_SDK_EXPORT {
        return Err(PackagingError::SnapshotSdkDrift(format!(
            "unexpected snapshot export symbol: {export}"
        )));
    }

    Ok(SnapshotSdkPins {
        wheel,
        wheel_sha256,
        module,
        module_sha256,
        receipt_sha256,
        export,
    })
}

pub fn verify_header_symbol_manifest(header_text: &str) -> Result<Vec<String>, PackagingError> {
    let mut found = Vec::with_capacity(REQUIRED_HOST_CORE_SYMBOLS.len());
    for &symbol in &REQUIRED_HOST_CORE_SYMBOLS {
        let needle = format!("{symbol}(");
        if !header_text.contains(&needle) {
            return Err(PackagingError::IncompatibleArtifact(format!(
                "host_core.h missing required C ABI declaration: {symbol}"
            )));
        }
        found.push(symbol.to_owned());
    }
    Ok(found)
}

pub fn verify_binary_markers(binary_bytes: &[u8]) -> Result<Vec<String>, PackagingError> {
    if binary_bytes.is_empty() {
        return Err(PackagingError::MissingArtifact(
            "runtime binary payload is empty".into(),
        ));
    }
    let mut verified = Vec::with_capacity(REQUIRED_RUNTIME_MARKERS.len());
    for &marker in &REQUIRED_RUNTIME_MARKERS {
        let needle = marker.as_bytes();
        let present = binary_bytes
            .windows(needle.len())
            .any(|window| window == needle);
        if !present {
            return Err(PackagingError::IncompatibleArtifact(format!(
                "runtime binary lacks required marker: {marker}"
            )));
        }
        verified.push(marker.to_owned());
    }
    Ok(verified)
}

/// Every required entry point is defined and exported by the runtime file itself.
pub fn verify_runtime_exports(binary_bytes: &[u8]) -> Result<usize, PackagingError> {
    let exported = crate::elf::exported_functions(binary_bytes)?;
    for &symbol in &REQUIRED_RUNTIME_EXPORTS {
        if !exported.contains(symbol) {
            return Err(PackagingError::IncompatibleArtifact(format!(
                "runtime binary does not export {symbol}"
            )));
        }
    }
    Ok(REQUIRED_RUNTIME_EXPORTS.len())
}

impl BuildRecord {
    pub fn to_canonical_json(&self) -> String {
        let mut map = BTreeMap::new();
        map.insert("schema".into(), JsonValue::Int(self.schema));
        map.insert("product".into(), JsonValue::Str(self.product.clone()));
        map.insert("platform".into(), JsonValue::Str(self.platform.clone()));
        map.insert(
            "runtime_flavor".into(),
            JsonValue::Str(self.runtime_flavor.clone()),
        );
        map.insert(
            "blender_version".into(),
            JsonValue::Str(self.blender_version.clone()),
        );
        map.insert(
            "blender_source_commit".into(),
            JsonValue::Str(self.blender_source_commit.clone()),
        );
        map.insert(
            "candidate_version".into(),
            JsonValue::Str(self.candidate_version.clone()),
        );
        map.insert(
            "source_revision".into(),
            JsonValue::Str(self.source_revision.clone()),
        );
        map.insert(
            "build_source_date_epoch".into(),
            JsonValue::Int(self.build_source_date_epoch),
        );
        map.insert(
            "patch_aggregate_sha256".into(),
            JsonValue::Str(self.patch_aggregate_sha256.clone()),
        );
        map.insert(
            "host_core_abi_version".into(),
            JsonValue::Int(u64::from(self.host_core_abi_version)),
        );
        map.insert(
            "runtime_binary_sha256".into(),
            JsonValue::Str(self.runtime_binary_sha256.clone()),
        );
        map.insert(
            "runtime_binary_size".into(),
            JsonValue::Int(self.runtime_binary_size),
        );
        map.insert(
            "snapshot_sdk_wheel_sha256".into(),
            JsonValue::Str(self.snapshot_sdk_wheel_sha256.clone()),
        );
        map.insert(
            "snapshot_sdk_module_sha256".into(),
            JsonValue::Str(self.snapshot_sdk_module_sha256.clone()),
        );
        map.insert(
            "snapshot_sdk_receipt_sha256".into(),
            JsonValue::Str(self.snapshot_sdk_receipt_sha256.clone()),
        );
        map.insert(
            "snapshot_sdk_runtime_qualified".into(),
            JsonValue::Bool(self.snapshot_sdk_runtime_qualified),
        );
        map.insert(
            "runtime_markers".into(),
            JsonValue::Array(
                self.runtime_markers
                    .iter()
                    .cloned()
                    .map(JsonValue::Str)
                    .collect(),
            ),
        );
        map.insert(
            "symbol_manifest".into(),
            JsonValue::Array(
                self.symbol_manifest
                    .iter()
                    .cloned()
                    .map(JsonValue::Str)
                    .collect(),
            ),
        );
        to_canonical_json(&JsonValue::Object(map))
    }

    pub fn canonical_sha256(&self) -> String {
        sha256_hex(self.to_canonical_json().as_bytes())
    }

    pub fn from_json(text: &str) -> Result<Self, PackagingError> {
        let map = parse_json_object(text).map_err(PackagingError::MalformedRecord)?;

        let req_str = |k: &str| -> Result<String, PackagingError> {
            map.get(k)
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
                .ok_or_else(|| PackagingError::MalformedRecord(format!("missing string {k}")))
        };
        let req_u64 = |k: &str| -> Result<u64, PackagingError> {
            map.get(k)
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| PackagingError::MalformedRecord(format!("missing integer {k}")))
        };
        let req_bool = |k: &str| -> Result<bool, PackagingError> {
            map.get(k)
                .and_then(JsonValue::as_bool)
                .ok_or_else(|| PackagingError::MalformedRecord(format!("missing boolean {k}")))
        };
        let req_str_vec = |k: &str| -> Result<Vec<String>, PackagingError> {
            let items = map
                .get(k)
                .and_then(JsonValue::as_array)
                .ok_or_else(|| PackagingError::MalformedRecord(format!("missing array {k}")))?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item.as_str().ok_or_else(|| {
                    PackagingError::MalformedRecord(format!("non-string entry in {k}"))
                })?;
                out.push(s.to_owned());
            }
            Ok(out)
        };

        let abi_raw = req_u64("host_core_abi_version")?;
        let host_core_abi_version = u32::try_from(abi_raw).map_err(|_| {
            PackagingError::MalformedRecord("host_core_abi_version out of u32 range".into())
        })?;

        Ok(Self {
            schema: req_u64("schema")?,
            product: req_str("product")?,
            platform: req_str("platform")?,
            runtime_flavor: req_str("runtime_flavor")?,
            blender_version: req_str("blender_version")?,
            blender_source_commit: req_str("blender_source_commit")?,
            candidate_version: req_str("candidate_version")?,
            source_revision: req_str("source_revision")?,
            build_source_date_epoch: req_u64("build_source_date_epoch")?,
            patch_aggregate_sha256: req_str("patch_aggregate_sha256")?,
            host_core_abi_version,
            runtime_binary_sha256: req_str("runtime_binary_sha256")?,
            runtime_binary_size: req_u64("runtime_binary_size")?,
            snapshot_sdk_wheel_sha256: req_str("snapshot_sdk_wheel_sha256")?,
            snapshot_sdk_module_sha256: req_str("snapshot_sdk_module_sha256")?,
            snapshot_sdk_receipt_sha256: req_str("snapshot_sdk_receipt_sha256")?,
            snapshot_sdk_runtime_qualified: req_bool("snapshot_sdk_runtime_qualified")?,
            runtime_markers: req_str_vec("runtime_markers")?,
            symbol_manifest: req_str_vec("symbol_manifest")?,
        })
    }
}

pub fn verify_build_record(
    record: &BuildRecord,
    expected: &ExpectedIdentity,
) -> Result<(), PackagingError> {
    if record.schema != BUILD_RECORD_SCHEMA {
        return Err(PackagingError::ProvenanceMismatch(format!(
            "unsupported build record schema: {}",
            record.schema
        )));
    }
    if record.product != PRODUCT {
        return Err(PackagingError::ProvenanceMismatch(format!(
            "unexpected product: {}",
            record.product
        )));
    }
    if record.platform != PLATFORM {
        return Err(PackagingError::IncompatibleArtifact(format!(
            "unsupported platform: {}",
            record.platform
        )));
    }
    if record.runtime_flavor != RUNTIME_FLAVOR {
        return Err(PackagingError::IncompatibleArtifact(format!(
            "unexpected runtime_flavor: {}",
            record.runtime_flavor
        )));
    }
    if record.blender_version != BLENDER_VERSION {
        return Err(PackagingError::IncompatibleArtifact(format!(
            "unexpected blender_version: {}",
            record.blender_version
        )));
    }
    if record.blender_source_commit != BLENDER_SOURCE_COMMIT {
        return Err(PackagingError::ProvenanceMismatch(format!(
            "blender_source_commit mismatch: {}",
            record.blender_source_commit
        )));
    }
    if !is_valid_version(&record.candidate_version)
        || record.candidate_version != expected.candidate_version
    {
        return Err(PackagingError::ProvenanceMismatch(format!(
            "candidate_version mismatch: expected {}, got {}",
            expected.candidate_version, record.candidate_version
        )));
    }
    if !is_valid_hex(&record.source_revision, 40)
        || record.source_revision != expected.source_revision
    {
        return Err(PackagingError::ProvenanceMismatch(format!(
            "source_revision mismatch: expected {}, got {}",
            expected.source_revision, record.source_revision
        )));
    }
    if record.build_source_date_epoch != expected.build_source_date_epoch {
        return Err(PackagingError::ProvenanceMismatch(format!(
            "build_source_date_epoch mismatch: expected {}, got {}",
            expected.build_source_date_epoch, record.build_source_date_epoch
        )));
    }
    if !is_valid_hex(&record.patch_aggregate_sha256, 64)
        || record.patch_aggregate_sha256 != expected.patch_aggregate_sha256
    {
        return Err(PackagingError::ProvenanceMismatch(format!(
            "patch_aggregate_sha256 mismatch: expected {}, got {}",
            expected.patch_aggregate_sha256, record.patch_aggregate_sha256
        )));
    }
    if record.host_core_abi_version != HOST_CORE_ABI_VERSION {
        return Err(PackagingError::AbiMismatch {
            expected: HOST_CORE_ABI_VERSION,
            actual: record.host_core_abi_version,
        });
    }
    if !is_valid_hex(&record.runtime_binary_sha256, 64) || record.runtime_binary_size == 0 {
        return Err(PackagingError::MalformedRecord(
            "invalid runtime_binary_sha256 or zero runtime_binary_size".into(),
        ));
    }

    // Snapshot SDK pin identity: never admit forged runtime_qualified=true in offline packaging.
    if record.snapshot_sdk_runtime_qualified {
        return Err(PackagingError::SnapshotSdkDrift(
            "snapshot SDK must remain runtime_qualified=false until Linux runtime smoke qualifies it"
                .into(),
        ));
    }
    if record.snapshot_sdk_wheel_sha256 != expected.snapshot_pins.wheel_sha256
        || record.snapshot_sdk_module_sha256 != expected.snapshot_pins.module_sha256
        || record.snapshot_sdk_receipt_sha256 != expected.snapshot_pins.receipt_sha256
    {
        return Err(PackagingError::SnapshotSdkDrift(
            "build record snapshot SDK pins do not match packaging/linux-x86_64-snapshot-sdk.json"
                .into(),
        ));
    }

    let markers: BTreeSet<&str> = record.runtime_markers.iter().map(String::as_str).collect();
    for &required in &REQUIRED_RUNTIME_MARKERS {
        if !markers.contains(required) {
            return Err(PackagingError::IncompatibleArtifact(format!(
                "build record missing required runtime marker: {required}"
            )));
        }
    }

    let symbols: BTreeSet<&str> = record.symbol_manifest.iter().map(String::as_str).collect();
    for &required in &REQUIRED_HOST_CORE_SYMBOLS {
        if !symbols.contains(required) {
            return Err(PackagingError::IncompatibleArtifact(format!(
                "build record missing required host-core symbol: {required}"
            )));
        }
    }

    Ok(())
}

pub fn render_snapshot_sdk_marker(pins: &SnapshotSdkPins) -> String {
    let mut map = BTreeMap::new();
    map.insert("schema".into(), JsonValue::Int(SNAPSHOT_SDK_SCHEMA));
    map.insert(
        "sdk_source".into(),
        JsonValue::Str(SNAPSHOT_SDK_SOURCE.into()),
    );
    map.insert("platform".into(), JsonValue::Str(PLATFORM.into()));
    map.insert(
        "wheel_sha256".into(),
        JsonValue::Str(pins.wheel_sha256.clone()),
    );
    map.insert(
        "module_sha256".into(),
        JsonValue::Str(pins.module_sha256.clone()),
    );
    map.insert(
        "receipt_sha256".into(),
        JsonValue::Str(pins.receipt_sha256.clone()),
    );
    map.insert("legacy_evidence".into(), JsonValue::Bool(false));
    map.insert("runtime_qualified".into(), JsonValue::Bool(false));
    to_canonical_json(&JsonValue::Object(map))
}

pub fn verify_snapshot_sdk_marker(
    marker_text: &str,
    pins: &SnapshotSdkPins,
) -> Result<(), PackagingError> {
    let obj = parse_json_object(marker_text).map_err(PackagingError::MalformedRecord)?;
    if obj.len() != 8 {
        return Err(PackagingError::SnapshotSdkDrift(
            "unexpected field count in .narwhal-sdk-source.json".into(),
        ));
    }
    if obj.get("schema").and_then(JsonValue::as_u64) != Some(SNAPSHOT_SDK_SCHEMA)
        || obj.get("sdk_source").and_then(JsonValue::as_str) != Some(SNAPSHOT_SDK_SOURCE)
        || obj.get("platform").and_then(JsonValue::as_str) != Some(PLATFORM)
        || obj.get("wheel_sha256").and_then(JsonValue::as_str) != Some(pins.wheel_sha256.as_str())
        || obj.get("module_sha256").and_then(JsonValue::as_str) != Some(pins.module_sha256.as_str())
        || obj.get("receipt_sha256").and_then(JsonValue::as_str)
            != Some(pins.receipt_sha256.as_str())
        || obj.get("legacy_evidence").and_then(JsonValue::as_bool) != Some(false)
        || obj.get("runtime_qualified").and_then(JsonValue::as_bool) != Some(false)
    {
        return Err(PackagingError::SnapshotSdkDrift(
            ".narwhal-sdk-source.json drifted from pinned snapshot SDK identity".into(),
        ));
    }
    Ok(())
}
