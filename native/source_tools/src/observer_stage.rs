//! Document observer staging (formerly `scripts/stage_document_observer.py`) and the
//! `observer-stage` CLI. Platform-neutral: the Linux bundle and the observer package
//! contracts use it; it moved out of the retired legacy Windows assembler.
use crate::windows_release::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn copy_file(source: &Path, target: &Path) -> R<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::copy(source, target)
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", source.display()))
}

pub const OBSERVER_SDIST: &str = "8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a";
pub const OBSERVER_HOSTS: [(&str, &str); 2] = [
    (
        "linux-x86_64",
        "d5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4",
    ),
    (
        "windows-x86_64",
        "1b59225812361ffd89e48eb1caf64a9f505aa1613da2058479b0b766fa976ce7",
    ),
];
/// Snapshot-SDK observer host (Linux only), admitted only when the caller names
/// `sdk_source = "snapshot"`; there is no automatic fallback between hosts.
pub const OBSERVER_SNAPSHOT_HOST: (&str, &str) = (
    "linux-x86_64",
    "6a6f8e6df1e62a1ff77275ba74b53a4113a55ed23e697404b8e1f29dbb1df98f",
);

/// Host hash admitted for `platform` under an explicit SDK source.
pub fn observer_selected_host(platform: &str, sdk_source: &str) -> R<&'static str> {
    match sdk_source {
        "stock" => OBSERVER_HOSTS
            .iter()
            .find(|(p, _)| *p == platform)
            .map(|(_, h)| *h)
            .ok_or_else(|| {
                format!("document observer pair is not runtime-qualified for {platform}; no incomplete package may be assembled")
            }),
        "snapshot" if platform == OBSERVER_SNAPSHOT_HOST.0 => Ok(OBSERVER_SNAPSHOT_HOST.1),
        _ => Err("unsupported explicit SDK source/platform; no fallback".into()),
    }
}

pub fn observer_library(platform: &str) -> &'static str {
    if platform == "windows-x86_64" {
        "_narwhal_document_observer.pyd"
    } else {
        "_narwhal_document_observer.so"
    }
}
pub fn observer_core(platform: &str) -> &'static str {
    if platform == "windows-x86_64" {
        "narwhal_application_core.dll"
    } else {
        "libnarwhal_application_core.so"
    }
}

pub const OBSERVER_LIFETIME_CHECKS: [(&str, &str); 11] = [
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
/// Resource contract named by every compact observer/core proof.
pub const OBSERVER_COMPACT_RESOURCE_CONTRACT: &str = "explicit-opt-in-cooperative-sdk-v1";
/// Fixed inputs of a compact observer/core proof (plus every core `src/**/*.rs`).
pub const OBSERVER_COMPACT_SOURCES: [&str; 17] = [
    "native/document_observer/observer.cpp",
    "native/document_observer/Cargo.toml",
    "native/document_observer/Cargo.lock",
    "native/document_observer/build.rs",
    "native/document_observer/native_sdk.cpp",
    "native/document_observer/observer_abi.h",
    "native/document_observer/src/lib.rs",
    "native/application_core/Cargo.toml",
    "native/application_core/Cargo.lock",
    "native/command_core/Cargo.toml",
    "native/pure_core/Cargo.toml",
    "native/application_core/include/narwhal_application_core.h",
    "narwhal3d/native_document_observer.py",
    "narwhal3d/native_object_registry.py",
    "narwhal3d/document_object_registry.py",
    "narwhal3d/model.py",
    "narwhal3d/native_document_session.py",
];
/// One `[pub[(..)]] mod name;` declaration, or None.
fn mod_declaration(line: &str) -> Option<&str> {
    let mut rest = line.trim();
    if let Some(after) = rest.strip_prefix("pub") {
        rest = after.trim_start();
        if rest.starts_with('(') {
            rest = rest[rest.find(')')? + 1..].trim_start();
        } else if after.len() == rest.len() {
            return None; // "pubmod"
        }
    }
    let name = rest.strip_prefix("mod")?;
    let name = name.strip_prefix(char::is_whitespace)?.trim_start();
    let name = name.strip_suffix(';')?.trim_end();
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(name)
}

/// Exact compact source closure (mirror of `native_document_observer.compact_sources`):
/// the fixed inputs plus each core crate's declared module tree from `src/lib.rs`
/// (`mod x;`, `#[path]`). An undeclared stray `.rs` never changes it; an unresolvable
/// declared module is an error.
pub fn compact_closure(source_root: &Path) -> R<Vec<String>> {
    let mut paths: Vec<String> = OBSERVER_COMPACT_SOURCES
        .iter()
        .map(|s| s.to_string())
        .collect();
    for crate_ in ["application_core", "command_core", "pure_core"] {
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![source_root.join("native").join(crate_).join("src/lib.rs")];
        while let Some(path) = pending.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let parent = path.parent().unwrap().to_path_buf();
            let name = path.file_name().unwrap().to_string_lossy();
            let base = if name == "lib.rs" || name == "mod.rs" {
                parent.clone()
            } else {
                parent.join(path.file_stem().unwrap())
            };
            let mut explicit: Option<String> = None;
            for raw in text.lines() {
                let line = raw.split("//").next().unwrap().trim();
                if line.is_empty() {
                    continue;
                }
                if line.starts_with("#[") {
                    if let Some(rest) = line.strip_prefix("#[path") {
                        let quoted: Vec<&str> = rest.split('"').collect();
                        if quoted.len() >= 3 {
                            explicit = Some(quoted[1].to_string());
                        }
                    }
                    continue;
                }
                if let Some(module) = mod_declaration(line) {
                    let child = match explicit.take() {
                        Some(relative) => parent.join(relative),
                        None => {
                            let flat = base.join(format!("{module}.rs"));
                            let nested = base.join(module).join("mod.rs");
                            if !flat.is_file() && nested.is_file() {
                                nested
                            } else {
                                flat
                            }
                        }
                    };
                    if !child.is_file() {
                        return Err(format!(
                            "undeclared compact module file: {}",
                            child.display()
                        ));
                    }
                    pending.push(child);
                }
                explicit = None;
            }
        }
        paths.extend(seen.into_iter().map(|p| {
            p.strip_prefix(source_root)
                .unwrap_or(&p)
                .to_string_lossy()
                .into_owned()
        }));
    }
    Ok(paths)
}

/// Additional compiled inputs of the native half (the shared serializer is already
/// bound by source_sha256). Ordinary receipts must bind these even without compact proof.
pub const OBSERVER_ABI_SOURCES: [&str; 6] = [
    "native/document_observer/Cargo.toml",
    "native/document_observer/Cargo.lock",
    "native/document_observer/build.rs",
    "native/document_observer/native_sdk.cpp",
    "native/document_observer/observer_abi.h",
    "native/document_observer/src/lib.rs",
];

/// Relative paths bound by a compact proof, shared by its producer and stager.
pub fn observer_compact_source_paths(source_root: &Path) -> R<Vec<String>> {
    compact_closure(source_root)
}

/// Validate a source-bound, runtime-qualified observer pair (formerly
/// `scripts/stage_document_observer.py`). Only the stock SDK host is admitted;
/// master-lifetime and compact proofs are Linux-only and are refused for every
/// other platform, never stripped.
pub fn validate_observer(
    source_root: &Path,
    native_directory: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
) -> R<(PathBuf, Value)> {
    validate_observer_for_sdk(
        source_root,
        native_directory,
        platform,
        observer_directory,
        core_path,
        "stock",
    )
}

/// [`validate_observer`] for an explicitly named SDK source (`stock` or, on
/// Linux only, `snapshot`).
pub fn validate_observer_for_sdk(
    source_root: &Path,
    native_directory: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
    sdk_source: &str,
) -> R<(PathBuf, Value)> {
    let host_hash = observer_selected_host(platform, sdk_source)?;
    let directory = observer_directory
        .map(Path::to_path_buf)
        .unwrap_or_else(|| native_directory.join("document-observer"));
    let library = directory.join(observer_library(platform));
    let receipt = directory.join("build.json");
    if directory.is_symlink() || !directory.is_dir() {
        return Err("qualified document-observer directory is required".into());
    }
    for path in [&library, &receipt] {
        if !is_regular(path) {
            return Err(format!(
                "missing regular document observer input: {}",
                path.file_name().unwrap().to_string_lossy()
            ));
        }
    }
    if fs::metadata(&receipt).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024 {
        return Err("observer receipt exceeds bound".into());
    }
    let record: Value = serde_json::from_slice(&fs::read(&receipt).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let actual = sha256_file(&library)?;
    if record["upstream_sdist_sha256"] != json!(OBSERVER_SDIST)
        || record["host"]["sha256"] != json!(host_hash)
    {
        return Err("observer dependency/host pair is not qualified".into());
    }
    let native_sha = if platform == "linux-x86_64" {
        let abi = directory.join("libnarwhal_document_observer.so");
        if !is_regular(&abi) {
            return Err("qualified native observer ABI required".into());
        }
        let expected: Map<String, Value> = OBSERVER_ABI_SOURCES
            .iter()
            .map(|rel| Ok((rel.to_string(), json!(sha256_file(&source_root.join(rel))?))))
            .collect::<R<_>>()?;
        if record["native_sources"] != Value::Object(expected) {
            return Err("observer native ABI qualified source mismatch".into());
        }
        Some(json!(sha256_file(&abi)?))
    } else {
        None
    };
    let qualified = record["entries"].as_array().into_iter().flatten().any(|e| {
        (e["label"] == json!("control") || e["label"] == json!("restored"))
            && e["status"] == json!("GREEN")
            && e["sha256"] == json!(actual)
            && native_sha
                .as_ref()
                .is_none_or(|sha| e["native_abi_sha256"] == *sha)
    });
    if !qualified {
        return Err("observer binary does not match a qualified control".into());
    }
    let integration = &record["integration"];
    if ["loader", "registry"]
        .iter()
        .any(|n| integration[*n]["status"] != json!("GREEN"))
    {
        return Err("observer integration qualification missing".into());
    }
    for (key, fields, relative) in [
        (
            "source_sha256",
            &record,
            "native/document_observer/observer.cpp",
        ),
        (
            "adapter_sha256",
            integration,
            "narwhal3d/native_object_registry.py",
        ),
        (
            "loader_sha256",
            integration,
            "narwhal3d/native_document_observer.py",
        ),
    ] {
        let digest = sha256_file(&source_root.join(relative))?;
        if fields[key].as_str() != Some(&digest) {
            return Err(format!("observer qualified source mismatch: {relative}"));
        }
    }
    let core = core_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| native_directory.join(observer_core(platform)));
    if !is_regular(&core) || integration["core_sha256"].as_str() != Some(&sha256_file(&core)?) {
        return Err("observer/application-core pair differs from qualified inputs".into());
    }
    let core_sha = sha256_file(&core)?;
    if let Some(proof) = record.get("master_lifetime") {
        // Absence is conservative; a supplied invalid proof is an assembly error,
        // never silently stripped or promoted. Windows lifetime is not qualified.
        let checks: Map<String, Value> = OBSERVER_LIFETIME_CHECKS
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        let expected = json!({"abi": 1, "platform": platform, "library_sha256": actual, "native_abi_sha256": native_sha,
            "host_sha256": host_hash, "source_sha256": record["source_sha256"],
            "loader_sha256": integration["loader_sha256"], "checks": checks});
        if platform != "linux-x86_64"
            || !proof.is_object()
            || expected
                .as_object()
                .unwrap()
                .iter()
                .any(|(k, v)| proof.get(k) != Some(v))
        {
            return Err("invalid or unsupported master lifetime qualification proof".into());
        }
    }
    if let Some(proof) = record.get("compact") {
        let paths = compact_closure(source_root)?;
        let mut sources = Map::new();
        for path in paths {
            let digest = sha256_file(&source_root.join(&path))?;
            sources.insert(path, json!(digest));
        }
        let expected = json!({"version": 1,
            "resource_contract": OBSERVER_COMPACT_RESOURCE_CONTRACT,
            "observer_sha256": actual, "native_abi_sha256": native_sha, "core_sha256": core_sha, "sources": sources});
        if platform != "linux-x86_64" || proof != &expected {
            return Err("invalid compact source-qualified observer/core pair".into());
        }
    }
    Ok((library, record))
}

/// Language-neutral digest of a compact proof's source map: SHA256 over
/// `path NUL sha256 LF` in sorted path order. Mirrored by the runtime loader
/// (`narwhal3d/native_document_observer.py::_sources_digest`).
pub fn compact_sources_digest(sources: &Map<String, Value>) -> R<String> {
    let mut hasher = Sha256::new();
    for (path, digest) in sources {
        let digest = digest
            .as_str()
            .ok_or("compact proof source digest must be a string")?;
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Packaged compact admission record (OURS): binds the shipped observer and
/// application-core binaries to the source digest proven at staging time.
pub fn compact_package_record(proof: &Value) -> R<Value> {
    let sources = proof["sources"]
        .as_object()
        .ok_or("compact proof lacks its source map")?;
    Ok(json!({"version": 1,
        "observer_sha256": proof["observer_sha256"], "core_sha256": proof["core_sha256"],
        "sources_sha256": compact_sources_digest(sources)?}))
}

pub fn stage_observer(
    source_root: &Path,
    native_directory: &Path,
    app_root: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
) -> R<Value> {
    stage_observer_for_sdk(
        source_root,
        native_directory,
        app_root,
        platform,
        observer_directory,
        core_path,
        "stock",
    )
}

/// [`stage_observer`] for an explicitly named SDK source.
pub fn stage_observer_for_sdk(
    source_root: &Path,
    native_directory: &Path,
    app_root: &Path,
    platform: &str,
    observer_directory: Option<&Path>,
    core_path: Option<&Path>,
    sdk_source: &str,
) -> R<Value> {
    let (library, record) = validate_observer_for_sdk(
        source_root,
        native_directory,
        platform,
        observer_directory,
        core_path,
        sdk_source,
    )?;
    let destination = app_root.join("narwhal3d/native/document-observer");
    if fs::symlink_metadata(&destination).is_ok() {
        return Err("observer package destination already exists".into());
    }
    fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
    copy_file(&library, &destination.join(library.file_name().unwrap()))?;
    if platform == "linux-x86_64" {
        copy_file(
            &library
                .parent()
                .unwrap()
                .join("libnarwhal_document_observer.so"),
            &destination.join("libnarwhal_document_observer.so"),
        )?;
    }
    // Relocation-safe qualification fields only; no private scratch paths.
    let pick = |value: &Value, keys: &[&str]| -> R<Value> {
        let mut out = Map::new();
        for key in keys {
            out.insert(
                key.to_string(),
                value
                    .get(*key)
                    .cloned()
                    .ok_or_else(|| format!("observer receipt lacks {key}"))?,
            );
        }
        Ok(Value::Object(out))
    };
    let mut compact = pick(
        &record,
        &["upstream_sdist_sha256", "source_sha256", "integration"],
    )?;
    if platform == "linux-x86_64" {
        compact["native_sources"] = record["native_sources"].clone();
    }
    if let Some(proof) = record.get("compact") {
        compact["compact"] = proof.clone();
        // validate_observer just checked this proof against the source tree; a
        // package ships no sources, so bind the shipped binaries to that digest.
        compact["compact_package"] = compact_package_record(proof)?;
    }
    if let Some(proof) = record.get("master_lifetime") {
        compact["master_lifetime"] = pick(
            proof,
            &[
                "abi",
                "platform",
                "library_sha256",
                "native_abi_sha256",
                "host_sha256",
                "source_sha256",
                "loader_sha256",
                "checks",
            ],
        )?;
    }
    compact["host"] = pick(
        &record["host"],
        &["version", "sha256", "cache_tag", "soabi"],
    )?;
    compact["entries"] = Value::Array(
        record["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                pick(
                    e,
                    if platform == "linux-x86_64" {
                        &["label", "status", "sha256", "native_abi_sha256"]
                    } else {
                        &["label", "status", "sha256"]
                    },
                )
            })
            .collect::<R<_>>()?,
    );
    let text = serde_json::to_string_pretty(&compact).unwrap() + "\n";
    fs::write(destination.join("build.json"), text).map_err(|e| e.to_string())?;
    Ok(json!({"sha256": sha256_file(&library)?,
              "qualification": "paired runtime/source qualification; not a new release approval"}))
}

const OBSERVER_STAGE_USAGE: &str = "\
Usage:
  narwhal-source-tools observer-stage selected-host --platform <PLATFORM> [--sdk-source <stock|snapshot>]
  narwhal-source-tools observer-stage validate --source-root <PATH> --native-dir <PATH> --platform <PLATFORM>
      [--observer-dir <PATH>] [--core-path <PATH>] [--sdk-source <stock|snapshot>]
  narwhal-source-tools observer-stage stage --source-root <PATH> --native-dir <PATH> --app-root <PATH>
      --platform <PLATFORM> [--observer-dir <PATH>] [--core-path <PATH>] [--sdk-source <stock|snapshot>]
";

fn observer_stage_cli(args: &[String]) -> R<()> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(OBSERVER_STAGE_USAGE.into());
    };
    let mut flags: std::collections::BTreeMap<&str, &str> = std::collections::BTreeMap::new();
    let mut rest = args[1..].iter();
    while let Some(flag) = rest.next() {
        let name = match flag.as_str() {
            name @ ("--source-root" | "--native-dir" | "--app-root" | "--platform"
            | "--observer-dir" | "--core-path" | "--sdk-source") => name,
            other => return Err(format!("unrecognized argument: {other}")),
        };
        let value = rest
            .next()
            .ok_or_else(|| format!("missing value for {name}"))?;
        if flags.insert(name, value).is_some() {
            return Err(format!("duplicate argument: {name}"));
        }
    }
    let required = |name: &str| -> R<&str> {
        flags
            .get(name)
            .copied()
            .ok_or_else(|| format!("{name} is required"))
    };
    let path = |name: &str| flags.get(name).map(Path::new);
    let sdk_source = flags.get("--sdk-source").copied().unwrap_or("stock");
    match subcommand {
        "selected-host" => {
            println!(
                "{}",
                observer_selected_host(required("--platform")?, sdk_source)?
            );
        }
        "validate" => {
            let (library, _) = validate_observer_for_sdk(
                Path::new(required("--source-root")?),
                Path::new(required("--native-dir")?),
                required("--platform")?,
                path("--observer-dir"),
                path("--core-path"),
                sdk_source,
            )?;
            println!("{}", library.display());
        }
        "stage" => {
            let record = stage_observer_for_sdk(
                Path::new(required("--source-root")?),
                Path::new(required("--native-dir")?),
                Path::new(required("--app-root")?),
                required("--platform")?,
                path("--observer-dir"),
                path("--core-path"),
                sdk_source,
            )?;
            println!("{record}");
        }
        other => {
            return Err(format!(
                "unknown subcommand: {other}\n{OBSERVER_STAGE_USAGE}"
            ));
        }
    }
    Ok(())
}

/// Entry point for `narwhal-source-tools observer-stage ...` (validate or stage a
/// qualified observer pair for an explicit SDK source); returns the exit code.
pub fn observer_stage_main(args: &[String]) -> i32 {
    match observer_stage_cli(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("observer-stage: error: {e}");
            2
        }
    }
}

#[cfg(test)]
#[path = "observer_stage_tests.rs"]
mod tests;
