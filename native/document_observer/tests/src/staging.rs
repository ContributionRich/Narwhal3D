//! Package only a source-bound, runtime-qualified document observer pair.
//!
//! No builds or native imports on the assembly host. The qualified runtime tests run
//! before this step; existing platform ELF/runtime gates remain mandatory afterward.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub const SDIST_SHA256: &str = "8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a";
pub const HOST_LINUX_X86_64: &str =
    "d5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4";
pub const HOST_WINDOWS_X86_64: &str =
    "1b59225812361ffd89e48eb1caf64a9f505aa1613da2058479b0b766fa976ce7";
pub const SNAPSHOT_HOST_LINUX_X86_64: &str =
    "6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f";

pub const LIFETIME_CHECKS: &[(&str, &str)] = &[
    ("control", "GREEN"),
    ("history", "GREEN"),
    ("observer", "GREEN"),
    ("loader", "GREEN"),
    ("registry", "GREEN"),
    ("unload", "GREEN"),
    ("capability", "GREEN"),
    ("mutation-retention", "RED"),
    ("mutation-premature", "RED"),
    ("mutation-copy", "RED"),
    ("mutation-unload", "RED"),
];

pub const COMPACT_RESOURCE_CONTRACT: &str = "explicit-opt-in-cooperative-sdk-v1";
const MAX_RECEIPT_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageResult {
    pub sha256: String,
    pub qualification: String,
}

impl StageResult {
    pub fn to_json(&self) -> Value {
        json!({
            "sha256": self.sha256,
            "qualification": self.qualification,
        })
    }
}

pub fn hosts() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("linux-x86_64", HOST_LINUX_X86_64),
        ("windows-x86_64", HOST_WINDOWS_X86_64),
    ])
}

pub fn libraries() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("linux-x86_64", "_narwhal_document_observer.so"),
        ("windows-x86_64", "_narwhal_document_observer.pyd"),
    ])
}

pub fn cores() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("linux-x86_64", "libnarwhal_application_core.so"),
        ("windows-x86_64", "narwhal_application_core.dll"),
    ])
}

pub fn library_name(platform: &str) -> Result<&'static str, String> {
    match platform {
        "linux-x86_64" => Ok("_narwhal_document_observer.so"),
        "windows-x86_64" => Ok("_narwhal_document_observer.pyd"),
        _ => Err(format!(
            "document observer pair is not runtime-qualified for {platform}; no incomplete package may be assembled"
        )),
    }
}

pub fn core_name(platform: &str) -> Result<&'static str, String> {
    match platform {
        "linux-x86_64" => Ok("libnarwhal_application_core.so"),
        "windows-x86_64" => Ok("narwhal_application_core.dll"),
        _ => Err(format!(
            "document observer pair is not runtime-qualified for {platform}; no incomplete package may be assembled"
        )),
    }
}

pub fn selected_host(platform: &str, sdk_source: &str) -> Result<&'static str, String> {
    if sdk_source == "stock" {
        return match platform {
            "linux-x86_64" => Ok(HOST_LINUX_X86_64),
            "windows-x86_64" => Ok(HOST_WINDOWS_X86_64),
            _ => Err(format!(
                "document observer pair is not runtime-qualified for {platform}; no incomplete package may be assembled"
            )),
        };
    }
    if sdk_source == "snapshot" && platform == "linux-x86_64" {
        return Ok(SNAPSHOT_HOST_LINUX_X86_64);
    }
    Err("unsupported explicit SDK source/platform; no fallback".into())
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn lifetime_checks_json() -> Value {
    let mut map = Map::new();
    for (k, v) in LIFETIME_CHECKS {
        map.insert((*k).to_string(), Value::String((*v).to_string()));
    }
    Value::Object(map)
}

fn is_regular_non_symlink(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => !meta.file_type().is_symlink() && meta.file_type().is_file(),
        Err(_) => false,
    }
}

fn is_dir_non_symlink(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => !meta.file_type().is_symlink() && meta.file_type().is_dir(),
        Err(_) => false,
    }
}

fn collect_rs_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    let read_dir = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in read_dir {
        let entry = entry.map_err(|err| format!("failed to read entry: {err}"))?;
        entries.push(entry.path());
    }
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_rs_files(root, &path, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            let rel = path
                .strip_prefix(root)
                .map_err(|err| format!("strip_prefix failed: {err}"))?;
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

pub fn compact_source_paths(source_root: &Path) -> Result<Vec<String>, String> {
    let mut paths = vec![
        "native/document_observer/observer.cpp".to_string(),
        "native/application_core/Cargo.toml".to_string(),
        "native/application_core/Cargo.lock".to_string(),
        "native/command_core/Cargo.toml".to_string(),
        "native/pure_core/Cargo.toml".to_string(),
        "native/application_core/include/narwhal_application_core.h".to_string(),
        "narwhal3d/native_document_observer.py".to_string(),
        "narwhal3d/native_object_registry.py".to_string(),
        "narwhal3d/document_object_registry.py".to_string(),
        "narwhal3d/model.py".to_string(),
        "narwhal3d/native_document_session.py".to_string(),
    ];
    for crate_name in ["application_core", "command_core", "pure_core"] {
        let src_dir = source_root.join("native").join(crate_name).join("src");
        collect_rs_files(source_root, &src_dir, &mut paths)?;
    }
    Ok(paths)
}

/// Mirror the runtime's source-bound opt-in gate.
///
/// Absence is deliberately conservative. A supplied invalid proof is an assembly
/// error, never silently stripped or promoted. Windows lifetime is not qualified.
pub fn validate_lifetime(
    record: &Value,
    actual: &str,
    platform: &str,
    sdk_source: &str,
) -> Result<(), String> {
    let Some(proof) = record.get("master_lifetime") else {
        return Ok(());
    };
    let host_hash = selected_host(platform, sdk_source)?;
    let source_sha = record.get("source_sha256").and_then(Value::as_str);
    let loader_sha = record
        .get("integration")
        .and_then(|v| v.get("loader_sha256"))
        .and_then(Value::as_str);
    let Some(proof_obj) = proof.as_object() else {
        return Err("invalid or unsupported master lifetime qualification proof".into());
    };
    let expected_checks = lifetime_checks_json();
    let valid = platform == "linux-x86_64"
        && proof_obj.get("abi") == Some(&json!(1))
        && proof_obj.get("platform").and_then(Value::as_str) == Some(platform)
        && proof_obj.get("library_sha256").and_then(Value::as_str) == Some(actual)
        && proof_obj.get("host_sha256").and_then(Value::as_str) == Some(host_hash)
        && source_sha.is_some()
        && proof_obj.get("source_sha256").and_then(Value::as_str) == source_sha
        && loader_sha.is_some()
        && proof_obj.get("loader_sha256").and_then(Value::as_str) == loader_sha
        && proof_obj.get("checks") == Some(&expected_checks);
    if !valid {
        return Err("invalid or unsupported master lifetime qualification proof".into());
    }
    Ok(())
}

pub fn validate(
    source_root: &Path,
    native_directory: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
    sdk_source: &str,
) -> Result<(PathBuf, Value), String> {
    let lib_name = library_name(platform)?;
    let default_core_name = core_name(platform)?;
    let host_hash = selected_host(platform, sdk_source)?;
    let directory = match observer_directory {
        Some(dir) => dir.to_path_buf(),
        None => native_directory.join("document-observer"),
    };
    if !is_dir_non_symlink(&directory) {
        return Err("qualified document-observer directory is required".into());
    }
    let library = directory.join(lib_name);
    let receipt = directory.join("build.json");
    for (path, name) in [(&library, lib_name), (&receipt, "build.json")] {
        if !is_regular_non_symlink(path) {
            return Err(format!("missing regular document observer input: {name}"));
        }
    }
    let receipt_size = fs::metadata(&receipt)
        .map_err(|err| format!("failed to stat receipt {}: {err}", receipt.display()))?
        .len();
    if receipt_size > MAX_RECEIPT_BYTES {
        return Err("observer receipt exceeds bound".into());
    }
    let receipt_text = fs::read_to_string(&receipt)
        .map_err(|err| format!("failed to read receipt {}: {err}", receipt.display()))?;
    let record: Value = serde_json::from_str(&receipt_text)
        .map_err(|err| format!("invalid observer receipt JSON: {err}"))?;
    let actual = sha256_file(&library)?;
    let sdist_ok =
        record.get("upstream_sdist_sha256").and_then(Value::as_str) == Some(SDIST_SHA256);
    let host_ok = record
        .get("host")
        .and_then(|h| h.get("sha256"))
        .and_then(Value::as_str)
        == Some(host_hash);
    if !sdist_ok || !host_ok {
        return Err("observer dependency/host pair is not qualified".into());
    }
    let entry_match = record
        .get("entries")
        .and_then(Value::as_array)
        .is_some_and(|entries| {
            entries.iter().any(|item| {
                let label = item.get("label").and_then(Value::as_str);
                let status = item.get("status").and_then(Value::as_str);
                let sha = item.get("sha256").and_then(Value::as_str);
                matches!(label, Some("control" | "restored"))
                    && status == Some("GREEN")
                    && sha == Some(actual.as_str())
            })
        });
    if !entry_match {
        return Err("observer binary does not match a qualified control".into());
    }
    let integration = record.get("integration").and_then(Value::as_object);
    let integration_ok = integration.is_some_and(|obj| {
        ["loader", "registry"].iter().all(|name| {
            obj.get(*name)
                .and_then(|v| v.get("status"))
                .and_then(Value::as_str)
                == Some("GREEN")
        })
    });
    if !integration_ok {
        return Err("observer integration qualification missing".into());
    }
    let source_checks = [
        (
            "source_sha256",
            record.get("source_sha256").and_then(Value::as_str),
            "native/document_observer/observer.cpp",
        ),
        (
            "adapter_sha256",
            integration
                .and_then(|obj| obj.get("adapter_sha256"))
                .and_then(Value::as_str),
            "narwhal3d/native_object_registry.py",
        ),
        (
            "loader_sha256",
            integration
                .and_then(|obj| obj.get("loader_sha256"))
                .and_then(Value::as_str),
            "narwhal3d/native_document_observer.py",
        ),
    ];
    for (_key, field_val, relative) in source_checks {
        let expected_sha = sha256_file(&source_root.join(relative))?;
        if field_val != Some(expected_sha.as_str()) {
            return Err(format!("observer qualified source mismatch: {relative}"));
        }
    }
    let core = match core_path {
        Some(path) => path.to_path_buf(),
        None => native_directory.join(default_core_name),
    };
    let core_sha_recorded = integration
        .and_then(|obj| obj.get("core_sha256"))
        .and_then(Value::as_str);
    if !is_regular_non_symlink(&core) || core_sha_recorded != Some(sha256_file(&core)?.as_str()) {
        return Err("observer/application-core pair differs from qualified inputs".into());
    }
    validate_lifetime(&record, &actual, platform, sdk_source)?;
    if let Some(proof) = record.get("compact") {
        let paths = compact_source_paths(source_root)?;
        let mut sources_map = Map::new();
        for rel in paths {
            let digest = sha256_file(&source_root.join(&rel))?;
            sources_map.insert(rel, Value::String(digest));
        }
        let expected_compact = json!({
            "version": 1,
            "resource_contract": COMPACT_RESOURCE_CONTRACT,
            "observer_sha256": actual,
            "core_sha256": sha256_file(&core)?,
            "sources": Value::Object(sources_map),
        });
        if platform != "linux-x86_64" || proof != &expected_compact {
            return Err("invalid compact source-qualified observer/core pair".into());
        }
    }
    Ok((library, record))
}

fn compact_receipt(record: &Value) -> Result<Value, String> {
    let mut compact = Map::new();
    for key in ["upstream_sdist_sha256", "source_sha256", "integration"] {
        let value = record
            .get(key)
            .ok_or_else(|| format!("missing required receipt field: {key}"))?;
        compact.insert(key.to_string(), value.clone());
    }
    if let Some(compact_proof) = record.get("compact") {
        compact.insert("compact".to_string(), compact_proof.clone());
    }
    if let Some(proof) = record.get("master_lifetime") {
        let mut compacted_proof = Map::new();
        for key in [
            "abi",
            "platform",
            "library_sha256",
            "host_sha256",
            "source_sha256",
            "loader_sha256",
            "checks",
        ] {
            let value = proof
                .get(key)
                .ok_or_else(|| format!("missing required master_lifetime field: {key}"))?;
            compacted_proof.insert(key.to_string(), value.clone());
        }
        compact.insert(
            "master_lifetime".to_string(),
            Value::Object(compacted_proof),
        );
    }
    let host = record
        .get("host")
        .ok_or_else(|| "missing required receipt field: host".to_string())?;
    let mut compacted_host = Map::new();
    for key in ["version", "sha256", "cache_tag", "soabi"] {
        let value = host
            .get(key)
            .ok_or_else(|| format!("missing required host field: {key}"))?;
        compacted_host.insert(key.to_string(), value.clone());
    }
    compact.insert("host".to_string(), Value::Object(compacted_host));
    let entries = record
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing required receipt field: entries".to_string())?;
    let mut compacted_entries = Vec::with_capacity(entries.len());
    for item in entries {
        let mut compacted_item = Map::new();
        for key in ["label", "status", "sha256"] {
            let value = item
                .get(key)
                .ok_or_else(|| format!("missing required entry field: {key}"))?;
            compacted_item.insert(key.to_string(), value.clone());
        }
        compacted_entries.push(Value::Object(compacted_item));
    }
    compact.insert("entries".to_string(), Value::Array(compacted_entries));
    Ok(Value::Object(compact))
}

pub fn stage(
    source_root: &Path,
    native_directory: &Path,
    app_root: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
    sdk_source: &str,
) -> Result<StageResult, String> {
    let (library, record) = validate(
        source_root,
        native_directory,
        platform,
        observer_directory,
        core_path,
        sdk_source,
    )?;
    let destination = app_root.join("narwhal3d/native/document-observer");
    if destination.exists() {
        return Err("observer package destination already exists".into());
    }
    fs::create_dir_all(&destination)
        .map_err(|err| format!("failed to create {}: {err}", destination.display()))?;
    let lib_file_name = library
        .file_name()
        .ok_or_else(|| "invalid observer library path".to_string())?;
    fs::copy(&library, destination.join(lib_file_name))
        .map_err(|err| format!("failed to copy observer library: {err}"))?;
    let compact = compact_receipt(&record)?;
    let rendered = serde_json::to_string_pretty(&compact)
        .map_err(|err| format!("failed to serialize compact receipt: {err}"))?;
    fs::write(destination.join("build.json"), format!("{rendered}\n"))
        .map_err(|err| format!("failed to write staged build.json: {err}"))?;
    Ok(StageResult {
        sha256: sha256_file(&library)?,
        qualification: "paired runtime/source qualification; not a new release approval".into(),
    })
}
