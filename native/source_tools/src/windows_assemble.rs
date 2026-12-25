//! Windows x86_64 portable prerelease assembly (formerly
//! `scripts/assemble_windows_release.py`) and the `windows-release` CLI.
//!
//! The assembler admits a separately built engineering ZIP, replaces its
//! application with the public source, stages native inputs and the qualified
//! document observer, writes the manifest and a deterministic ZIP, and removes
//! every output again on any refusal.
use crate::{pure_gate, windows_release::*};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const SOURCE_DIRECTORIES: [&str; 3] = ["narwhal3d", "launch", "licenses"];
pub const REMOVE_SUFFIXES: [&str; 5] = [".pyc", ".pyo", ".pdb", ".lib", ".exp"];
pub const REMOVE_NAMES: [&str; 3] = ["datatoc.exe", "makesdna.exe", "makesrna.exe"];
pub const EXACT_SAVE_HELPER_NAME: &str = "brep_writer-win32-amd64.exe";
pub const EXACT_SAVE_LICENSE_NAME: &str = "openNURBS-LICENSE.txt";
/// Private helper payload must never reach the source package, which is copied verbatim.
pub const EXCLUDED_SOURCE_FILE: &str = concat!("kernel/brep_", "writer.cpp");
pub const EXCLUDED_SOURCE_TREE: &str = "kernel/bin";

pub fn require_file(path: &Path, label: &str) -> R<PathBuf> {
    if !is_regular(path) {
        return Err(format!("missing regular {label}: {}", path.display()));
    }
    Ok(path.to_path_buf())
}

pub fn validate_launcher_version(path: &Path, version: &str) -> R<()> {
    let data = fs::read(require_file(path, "Windows launcher")?).map_err(|e| e.to_string())?;
    let markers = [
        utf16le("NARWHAL3D_VERSION"),
        utf16le("NARWHAL3D_PACKAGE_PATH"),
        utf16le(version),
    ];
    if !data.starts_with(b"MZ") || markers.iter().any(|m| !contains(&data, m)) {
        return Err(format!(
            "Windows launcher is not compiled for release {version}"
        ));
    }
    Ok(())
}

/// Extract an engineering ZIP with one CRC-valid root; returns that root.
pub fn safe_extract(archive_path: &Path, destination: &Path) -> R<PathBuf> {
    let mut archive = open_zip(archive_path)?;
    let mut roots = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let name = entry.name().to_owned();
        let parts: Vec<&str> = name.split('/').filter(|p| !p.is_empty()).collect();
        if name.starts_with('/') || parts.contains(&"..") || parts.is_empty() {
            return Err(format!("unsafe engineering ZIP path: {name}"));
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(format!("engineering ZIP contains a symlink: {name}"));
        }
        roots.insert(parts[0].to_owned());
        if std::io::copy(&mut entry, &mut std::io::sink()).is_err() {
            return Err("engineering ZIP must have one CRC-valid root".into());
        }
    }
    if roots.len() != 1 {
        return Err("engineering ZIP must have one CRC-valid root".into());
    }
    extract_all(&mut archive, destination)?;
    Ok(destination.join(roots.into_iter().next().unwrap()))
}

/// Refuse private helper payload in the source; it is never deleted silently.
pub fn validate_source_package(source_root: &Path) -> R<()> {
    let package = source_root.join("narwhal3d");
    fn visit(base: &Path, dir: &Path) -> R<()> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let relative = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if relative == EXCLUDED_SOURCE_FILE
                || relative.starts_with(&format!("{EXCLUDED_SOURCE_TREE}/"))
            {
                return Err(format!(
                    "excluded private payload is present in source package: narwhal3d/{relative}"
                ));
            }
            if relative == EXCLUDED_SOURCE_TREE && path.is_symlink() {
                return Err("excluded kernel/bin path must not be a symlink".into());
            }
            if path.is_dir() {
                visit(base, &path)?;
            }
        }
        Ok(())
    }
    if package.is_dir() {
        visit(&package, &package)?;
    }
    Ok(())
}

/// `shutil.copytree(symlinks=False)`: follows links, copies regular files.
pub fn copy_tree(source: &Path, target: &Path) -> R<()> {
    fs::create_dir_all(target).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(source).map_err(|e| format!("{}: {e}", source.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let destination = target.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &destination)?;
        } else {
            fs::copy(&path, &destination).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn copy_file(source: &Path, target: &Path) -> R<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::copy(source, target)
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", source.display()))
}

pub fn replace_public_source(package: &Path, source_root: &Path) -> R<()> {
    validate_source_package(source_root)?;
    let app = package.join("app");
    for name in SOURCE_DIRECTORIES {
        let source = source_root.join(name);
        if name == "narwhal3d" {
            require_file(&source.join("__init__.py"), name)?;
        }
        let target = app.join(name);
        let mut generated = Vec::new();
        if name == "narwhal3d" {
            for filename in GENERATED_PACKAGE_FILES {
                let path = app.join(filename);
                if is_regular(&path) {
                    let base = Path::new(filename).file_name().unwrap().to_owned();
                    generated.push((base, fs::read(&path).map_err(|e| e.to_string())?));
                }
            }
        }
        if fs::symlink_metadata(&target).is_ok() {
            fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
        }
        copy_tree(&source, &target)?;
        if !generated.is_empty() {
            let native = target.join("native");
            fs::create_dir_all(&native).map_err(|e| e.to_string())?;
            for (filename, data) in generated {
                fs::write(native.join(filename), data).map_err(|e| e.to_string())?;
            }
        }
    }
    for name in SOURCE_FILES {
        copy_file(
            &require_file(&source_root.join(name), name)?,
            &app.join(name),
        )?;
    }
    copy_file(
        &require_file(
            &source_root.join("native/application_core/OPENNURBS_LICENSE"),
            "application-core openNURBS license",
        )?,
        &app.join(APPLICATION_CORE_LICENSE),
    )
}

pub fn remove_forbidden_payload(package: &Path) -> R<()> {
    fn visit(base: &Path, dir: &Path) -> R<()> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_symlink() {
                return Err(format!(
                    "package contains a symlink: {}",
                    path.strip_prefix(base).unwrap().display()
                ));
            }
            if kind.is_dir() {
                if name == "__pycache__" {
                    fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
                } else {
                    visit(base, &path)?;
                }
            } else if REMOVE_SUFFIXES.contains(&suffix(&name).to_ascii_lowercase().as_str())
                || REMOVE_NAMES.contains(&name.as_str())
            {
                fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    visit(package, package)
}

pub fn copy_native_inputs(
    package: &Path,
    launcher: &Path,
    cdr_core: &Path,
    cdr_multiversion: &Path,
    welcome: &Path,
    version: &str,
) -> R<()> {
    validate_launcher_version(launcher, version)?;
    copy_file(launcher, &package.join("Narwhal3D.exe"))?;
    let runtime_native = package.join("app/runtime/windows-x86_64/bin");
    copy_file(
        &require_file(cdr_core, "Windows CDR core")?,
        &runtime_native.join("narwhal_cdr_core.dll"),
    )?;
    copy_file(
        &require_file(cdr_multiversion, "Windows CDR multiversion helper")?,
        &runtime_native.join("narwhal-cdr-multiversion.exe"),
    )?;
    copy_file(
        &require_file(welcome, "Windows native welcome")?,
        &runtime_native.join("narwhal-welcome.exe"),
    )
}

/// Stages the native modeling host after proving it is a Windows release build with both
/// `exact` and `dialogs` (its marker literal); a partial build is refused, not shipped.
pub fn copy_native_host(package: &Path, host: &Path) -> R<()> {
    let data = fs::read(require_file(host, "Windows native host")?).map_err(|e| e.to_string())?;
    if !data.starts_with(b"MZ") {
        return Err("Windows native host is not a Windows executable".into());
    }
    if !contains(&data, HOST_BUILD_FEATURES_MARKER) {
        return Err("Windows native host is not an exact + dialogs release build".into());
    }
    copy_file(
        host,
        &package.join(native_component_path("narwhal-host.exe")),
    )
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// The helper's `--version` line, or None when this host cannot execute a
/// Windows program (no Windows, no wine). Bounded to 60 seconds.
pub fn run_exact_save_helper(helper: &Path) -> R<Option<String>> {
    let mut command = if cfg!(windows) {
        Command::new(helper)
    } else if on_path("wine") {
        let mut wine = Command::new("wine");
        wine.arg(helper);
        wine
    } else {
        return Ok(None);
    };
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) if cfg!(windows) => return Err(format!("cannot execute exact-save helper: {e}")),
        Err(_) => return Ok(None),
    };
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > Duration::from_secs(60) => {
                let _ = child.kill();
                let _ = child.wait();
                if cfg!(windows) {
                    return Err("cannot execute exact-save helper: timed out".into());
                }
                return Ok(None);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("cannot execute exact-save helper: {e}")),
        }
    };
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!(
            "exact-save helper --version exited {}",
            status.code().unwrap_or(-1)
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.trim().lines().next().unwrap_or("").to_owned();
    if line != EXACT_SAVE_PROTOCOL && !line.starts_with(&format!("{EXACT_SAVE_PROTOCOL} ")) {
        return Err(format!("wrong exact-save helper protocol: {line:?}"));
    }
    Ok(Some(line))
}

/// Admit the separately built exact-save helper and its openNURBS license.
pub fn validate_exact_save_helper(directory: &Path) -> R<Value> {
    if !directory.is_dir() || directory.is_symlink() {
        return Err(format!(
            "exact-save helper directory is missing or symlinked: {}",
            directory.display()
        ));
    }
    let helper = require_file(&directory.join(EXACT_SAVE_HELPER_NAME), "exact-save helper")?;
    let license = require_file(
        &directory.join(EXACT_SAVE_LICENSE_NAME),
        "exact-save helper openNURBS license",
    )?;
    let mut head = [0u8; 2];
    let read = std::io::Read::read(
        &mut fs::File::open(&helper).map_err(|e| e.to_string())?,
        &mut head,
    )
    .map_err(|e| e.to_string())?;
    if read != 2 || &head != b"MZ" {
        return Err("exact-save helper is not a Windows executable".into());
    }
    Ok(json!({
        "size": fs::metadata(&helper).map_err(|e| e.to_string())?.len(),
        "sha256": sha256_file(&helper)?,
        "license_sha256": sha256_file(&license)?,
        "protocol": run_exact_save_helper(&helper)?,
    }))
}

/// Copy the verified helper and license; kernel/bin must start empty.
pub fn install_exact_save_helper(package: &Path, directory: &Path, record: &Value) -> R<()> {
    let helper_target = package.join(EXACT_SAVE_HELPER);
    let bin = helper_target.parent().unwrap();
    if bin.exists()
        && fs::read_dir(bin)
            .map_err(|e| e.to_string())?
            .next()
            .is_some()
    {
        return Err(
            "package already contains kernel/bin payload before exact-save helper installation"
                .into(),
        );
    }
    copy_file(
        &require_file(&directory.join(EXACT_SAVE_HELPER_NAME), "exact-save helper")?,
        &helper_target,
    )?;
    let license_target = package.join(EXACT_SAVE_LICENSE);
    copy_file(
        &require_file(
            &directory.join(EXACT_SAVE_LICENSE_NAME),
            "exact-save helper openNURBS license",
        )?,
        &license_target,
    )?;
    if record["sha256"].as_str() != Some(&sha256_file(&helper_target)?)
        || record["license_sha256"].as_str() != Some(&sha256_file(&license_target)?)
    {
        return Err("packaged exact-save helper differs from its verified input".into());
    }
    Ok(())
}

// ---- document observer staging (formerly scripts/stage_document_observer.py) ----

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

/// Verify a packaged (source-free) compact observer/core pair exactly as the
/// runtime loader does: the shipped binaries match both the compact proof and
/// its package record, the record matches the proof's source digest, every
/// fixed source input is listed, and every shipped `narwhal3d/` input matches.
/// Missing or foreign proofs are refused by name; there is no legacy fallback.
pub fn verify_compact_package(app_root: &Path, core: &Path) -> R<()> {
    let directory = app_root.join("narwhal3d/native/document-observer");
    let receipt = directory.join("build.json");
    let library = directory.join(observer_library("linux-x86_64"));
    let refuse = || "package-qualified compact observer/core pair required".to_string();
    let record: Value =
        serde_json::from_slice(&fs::read(&receipt).map_err(|_| refuse())?).map_err(|_| refuse())?;
    let (proof, package) = (&record["compact"], &record["compact_package"]);
    let Some(sources) = proof["sources"].as_object() else {
        return Err(refuse());
    };
    let keys: Vec<&str> = package
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let observer = json!(sha256_file(&library).map_err(|_| refuse())?);
    let core_sha = json!(sha256_file(core).map_err(|_| refuse())?);
    let shipped = sources
        .iter()
        .filter(|(path, _)| path.starts_with("narwhal3d/"))
        .all(|(path, digest)| sha256_file(&app_root.join(path)).ok().as_deref() == digest.as_str());
    if proof["version"] != json!(1)
        || proof["resource_contract"] != json!("explicit-opt-in-cooperative-sdk-v1")
        || proof["observer_sha256"] != observer
        || proof["native_abi_sha256"]
            != json!(
                sha256_file(&directory.join("libnarwhal_document_observer.so"))
                    .map_err(|_| refuse())?
            )
        || proof["core_sha256"] != core_sha
        || keys
            != [
                "core_sha256",
                "observer_sha256",
                "sources_sha256",
                "version",
            ]
        || package["version"] != json!(1)
        || package["observer_sha256"] != observer
        || package["core_sha256"] != core_sha
        || package["sources_sha256"] != json!(compact_sources_digest(sources)?)
        || !OBSERVER_COMPACT_SOURCES
            .iter()
            .all(|p| sources.contains_key(*p))
        || !shipped
    {
        return Err(refuse());
    }
    Ok(())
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

/// Validate and stage the observer pair against the packaged application core.
pub fn stage_document_observer(
    package: &Path,
    source_root: &Path,
    observer_directory: &Path,
) -> R<Value> {
    stage_observer(
        source_root,
        &package.join("app/runtime/windows-x86_64/bin"),
        &package.join("app"),
        PLATFORM,
        Some(observer_directory),
        Some(&package.join(native_component_path("narwhal_application_core.dll"))),
    )
}

/// The manifest record of one native component (mirrors `verify_native_component`).
pub fn native_record(package: &Path, source_root: &Path, name: &str) -> R<Value> {
    let path = require_file(
        &package.join(native_component_path(name)),
        &format!("native component {name}"),
    )?;
    let mut record = Map::new();
    record.insert(
        "size".into(),
        json!(fs::metadata(&path).map_err(|e| e.to_string())?.len()),
    );
    record.insert("sha256".into(), json!(sha256_file(&path)?));
    let mut extend = |value: Value| {
        if let Value::Object(map) = value {
            record.extend(map);
        }
    };
    match name {
        "narwhal-welcome.exe" => {
            let data = fs::read(&path).map_err(|e| e.to_string())?;
            if !WELCOME_MARKERS.iter().all(|m| contains(&data, m)) {
                return Err("Windows native welcome lacks its launch/request contract".into());
            }
            extend(json!({"launch_contract": 1}));
        }
        "narwhal_ui_core.dll" => extend(ui_core_record(package, source_root)?),
        "narwhal_pure_core.dll" => extend(pure_core_record(&path)?),
        "narwhal_application_core.dll" => {
            let identity = verify_application_core_identity(&path)?;
            extend(
                json!({"abi": APPLICATION_CORE_ABI, "history_abi": APPLICATION_CORE_HISTORY_ABI,
                          "machine": identity.machine, "exports": identity.exports}),
            );
        }
        "narwhal_automation.dll" => {
            let identity = verify_automation_core_identity(&path)?;
            extend(json!({"machine": identity.machine, "exports": identity.exports}));
        }
        "narwhal_geometry_core.dll" => {
            let identity = verify_geometry_core_identity(&path)?;
            extend(
                json!({"abi": GEOMETRY_CORE_ABI, "machine": identity.machine,
                          "exports": identity.exports, "dependencies": identity.dependencies,
                          "real_bintools_move": "airtight"}),
            );
        }
        "narwhal_platform_core.dll" => {
            let identity = verify_platform_core_identity(&path)?;
            extend(
                json!({"abi": PLATFORM_CORE_ABI, "machine": identity.machine,
                          "exports": identity.exports, "dependencies": identity.dependencies}),
            );
        }
        "narwhal-cdr-multiversion.exe" => extend(json!({"protocol": CDR_MULTIVERSION_PROTOCOL})),
        "narwhal-converter-supervisor.exe" => extend(json!({"memory_limit_probe_mib": 64})),
        "narwhal-document-core.exe" => extend(json!({
            "protocol": DOCUMENT_CORE_PROTOCOL,
            "source_aggregate_sha256": document_core_source_aggregate(source_root)?,
        })),
        _ => {}
    }
    Ok(Value::Object(record))
}

pub fn native_records(package: &Path, source_root: &Path) -> R<Map<String, Value>> {
    verify_application_core_copies(package)?;
    verify_application_core_source(package, source_root)?;
    let mut records = Map::new();
    for (name, _) in NATIVE_COMPONENT_PATHS {
        records.insert(name.into(), native_record(package, source_root, name)?);
    }
    Ok(records)
}

pub fn write_manifest(
    package: &Path,
    source_root: &Path,
    version: &str,
    revision: &str,
    mut native_components: Map<String, Value>,
    observer_record: &Value,
    exact_save_record: &Value,
) -> R<()> {
    native_components.insert(DOCUMENT_OBSERVER_RECORD.into(), observer_record.clone());
    let manifest = json!({
        "schema": 1,
        "product": PRODUCT,
        "version": version,
        "prerelease": true,
        "platform": PLATFORM,
        "package_format": FORMAT,
        "narwhal_source_revision": revision,
        "host_binary_sha256": sha256_file(&package.join(native_component_path("narwhal-host.exe")))?,
        "launcher_sha256": sha256_file(&package.join("Narwhal3D.exe"))?,
        "launcher_source_sha256": sha256_file(&source_root.join("packaging/windows/narwhal3d_launcher.c"))?,
        "native_components": native_components,
        "exact_save_helper": exact_save_record,
        "excluded_components": EXCLUDED_COMPONENTS,
        "validation": {
            "windows_packaged_native_host": true,
            "physical_gpu_real_window": false,
            "code_signed": false,
        },
        "inventory": inventory(package)?,
    });
    fs::write(
        package.join(MANIFEST),
        serde_json::to_string_pretty(&manifest).unwrap() + "\n",
    )
    .map_err(|e| e.to_string())
}

/// UTC civil date of a Unix timestamp (Howard Hinnant's algorithm).
pub fn civil(epoch: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = epoch.div_euclid(86_400);
    let seconds = epoch.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (seconds / 3600) as u32,
        (seconds / 60 % 60) as u32,
        (seconds % 60) as u32,
    )
}

/// Deterministic deflate ZIP of every file below `package`, rooted at its name.
pub fn write_zip(package: &Path, output: &Path, epoch: i64) -> R<()> {
    use zip::write::SimpleFileOptions;
    let (year, month, day, hour, minute, second) = civil(epoch.max(315_532_800));
    let stamp = zip::DateTime::from_date_and_time(
        year as u16,
        month as u8,
        day as u8,
        hour as u8,
        minute as u8,
        (second & !1) as u8,
    )
    .map_err(|e| e.to_string())?;
    let temporary = output.with_file_name(format!(
        "{}.part",
        output.file_name().unwrap().to_string_lossy()
    ));
    let _ = fs::remove_file(&temporary);
    let root = package.file_name().unwrap().to_string_lossy().into_owned();
    let mut writer = zip::ZipWriter::new(fs::File::create(&temporary).map_err(|e| e.to_string())?);
    for relative in walk_files(package)? {
        let path = package.join(&relative);
        let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(9))
            .last_modified_time(stamp)
            .unix_permissions(0o644)
            .large_file(size >= 0xffff_ffff);
        writer
            .start_file(format!("{root}/{relative}"), options)
            .map_err(|e| e.to_string())?;
        let mut file = fs::File::open(&path).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut writer).map_err(|e| e.to_string())?;
    }
    writer
        .finish()
        .map_err(|e| e.to_string())?
        .flush()
        .map_err(|e| e.to_string())?;
    fs::rename(&temporary, output).map_err(|e| e.to_string())?;
    let name = output.file_name().unwrap().to_string_lossy();
    fs::write(
        output.with_file_name(format!("{name}.sha256")),
        format!("{}  {name}\n", sha256_file(output)?),
    )
    .map_err(|e| e.to_string())
}

pub struct AssembleArgs {
    pub engineering_zip: PathBuf,
    pub source_root: PathBuf,
    pub source_revision: String,
    pub source_date_epoch: i64,
    pub version: String,
    pub launcher: PathBuf,
    pub cdr_core: PathBuf,
    pub cdr_multiversion: PathBuf,
    pub welcome: PathBuf,
    pub native_host: PathBuf,
    pub document_observer_dir: PathBuf,
    pub exact_save_helper_dir: PathBuf,
    pub output_dir: PathBuf,
}

fn absolute(path: &Path) -> R<PathBuf> {
    std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn assemble(args: &AssembleArgs) -> R<(PathBuf, PathBuf)> {
    validate_preview_version(&args.version)?;
    if args.source_revision.len() != 40
        || !args
            .source_revision
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("source revision must be 40 lowercase hexadecimal characters".into());
    }
    let source_root = absolute(&args.source_root)?;
    let output_dir = absolute(&args.output_dir)?;
    fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;
    let name = format!("Narwhal_3D-{}-Windows-x86_64", args.version);
    let package = output_dir.join(&name);
    let archive = output_dir.join(format!("{name}.zip"));
    let sidecar = output_dir.join(format!("{name}.zip.sha256"));
    if [&package, &archive, &sidecar]
        .iter()
        .any(|p| fs::symlink_metadata(p).is_ok())
    {
        return Err("refusing to overwrite an existing Windows release output".into());
    }
    let exact_save_dir = absolute(&args.exact_save_helper_dir)?;
    let exact_save_record = validate_exact_save_helper(&exact_save_dir)?;
    {
        let scratch = Scratch::new(&output_dir, ".narwhal-windows-assemble-")?;
        let engineering = safe_extract(
            &require_file(&absolute(&args.engineering_zip)?, "engineering ZIP")?,
            &scratch.0,
        )?;
        fs::rename(&engineering, &package).map_err(|e| e.to_string())?;
    }
    if fs::symlink_metadata(package.join(RETIRED_RUNTIME_DIR)).is_ok() {
        let _ = fs::remove_dir_all(&package);
        return Err("engineering ZIP still carries a Blender runtime; build it with the native-host builder".into());
    }
    let build = || -> R<()> {
        replace_public_source(&package, &source_root)?;
        copy_native_inputs(
            &package,
            &absolute(&args.launcher)?,
            &absolute(&args.cdr_core)?,
            &absolute(&args.cdr_multiversion)?,
            &absolute(&args.welcome)?,
            &args.version,
        )?;
        copy_native_host(&package, &absolute(&args.native_host)?)?;
        let observer_record = stage_document_observer(
            &package,
            &source_root,
            &absolute(&args.document_observer_dir)?,
        )?;
        fs::write(
            package.join("README-FIRST.txt"),
            format!(
                "Narwhal 3D {} early prerelease\n\n\
                 Extract the complete folder and run Narwhal3D.exe. Keep the app folder beside it.\n\
                 This build is unsigned; Windows SmartScreen may warn. Physical-GPU acceptance is pending.\n",
                args.version
            ),
        )
        .map_err(|e| e.to_string())?;
        remove_forbidden_payload(&package)?;
        install_exact_save_helper(&package, &exact_save_dir, &exact_save_record)?;
        let native = native_records(&package, &source_root)?;
        write_manifest(
            &package,
            &source_root,
            &args.version,
            &args.source_revision,
            native,
            &observer_record,
            &exact_save_record,
        )?;
        write_zip(&package, &archive, args.source_date_epoch)
    };
    if let Err(e) = build() {
        let _ = fs::remove_dir_all(&package);
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_file(&sidecar);
        return Err(e);
    }
    Ok((package, archive))
}

/// The application-core build driver: inventory before the build, then bind
/// the staged library to unchanged inputs and its exact ABI.
pub fn application_core_inputs(
    source: &Path,
    mode: &str,
    snapshot: &Path,
    library: Option<&Path>,
) -> R<()> {
    let inputs = json!(source_inventory(source, "application_core")?);
    match mode {
        "before" => {
            fs::write(snapshot, serde_json::to_vec(&inputs).unwrap()).map_err(|e| e.to_string())
        }
        "after" => {
            let before: Value =
                serde_json::from_slice(&fs::read(snapshot).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            if before != inputs {
                return Err("application-core source changed during build".into());
            }
            let library = library.ok_or("application-core library argument missing")?;
            verify_application_core_identity(library)?;
            let receipt = json!({"inputs": inputs, "sha256": sha256_file(library)?,
                                 "abi": APPLICATION_CORE_ABI, "history_abi": APPLICATION_CORE_HISTORY_ABI});
            fs::write(
                library.with_file_name("application-core-source.json"),
                serde_json::to_vec(&receipt).unwrap(),
            )
            .map_err(|e| e.to_string())
        }
        _ => Err("unknown application-core inventory mode".into()),
    }
}

fn sha256_bytes(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// Fixture-only assembler self-check (no packaging, no network).
pub fn self_check() -> R<()> {
    let check = |ok: bool, label: &str| -> R<()> {
        if ok {
            Ok(())
        } else {
            Err(format!("self-check failed: {label}"))
        }
    };
    check(
        RUNTIME_REVISION == "d13f752e3b9c4f8c261cda552b1021f8bcc0382c",
        "runtime revision",
    )?;
    check(
        EXACT_SAVE_HELPER == format!("app/narwhal3d/kernel/bin/{EXACT_SAVE_HELPER_NAME}"),
        "exact-save helper path",
    )?;
    let scratch = Scratch::new(&std::env::temp_dir(), "windows-assembler-self-check-")?;
    let root = &scratch.0;
    let source = root.join("source");
    let package = root.join("package");
    let write = |path: &Path, data: &[u8]| -> R<()> {
        fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
        fs::write(path, data).map_err(|e| e.to_string())
    };
    write(&source.join("narwhal3d/__init__.py"), b"# public source\n")?;
    write(&source.join("launch/bootstrap.py"), b"# launcher\n")?;
    write(&source.join("licenses/GPL.txt"), b"license\n")?;
    write(
        &source.join("native/application_core/OPENNURBS_LICENSE"),
        b"ordinal license\n",
    )?;
    for name in SOURCE_FILES {
        write(&source.join(name), format!("{name}\n").as_bytes())?;
    }
    let mut sorted = GENERATED_PACKAGE_FILES.to_vec();
    sorted.sort();
    for (index, relative) in sorted.iter().enumerate() {
        write(&package.join("app").join(relative), &[index as u8 + 1])?;
    }
    replace_public_source(&package, &source)?;
    for (index, relative) in sorted.iter().enumerate() {
        check(
            fs::read(package.join("app").join(relative)).ok() == Some(vec![index as u8 + 1]),
            "generated native libraries survive source replacement",
        )?;
    }
    check(
        fs::read(package.join("app/narwhal3d/__init__.py")).ok()
            == Some(b"# public source\n".to_vec()),
        "public source copied",
    )?;
    for payload in [
        "kernel/bin/helper.exe",
        "kernel/bin/nested/helper.exe",
        EXCLUDED_SOURCE_FILE,
    ] {
        let poisoned = root.join(format!("poisoned-{}", sha256_bytes(payload.as_bytes())));
        copy_tree(&source, &poisoned)?;
        write(
            &poisoned.join("narwhal3d").join(payload),
            b"private payload",
        )?;
        check(
            validate_source_package(&poisoned).is_err(),
            &format!("accepted source payload {payload}"),
        )?;
    }
    let helper = root.join("helper");
    write(&helper.join(EXACT_SAVE_LICENSE_NAME), b"license\n")?;
    write(
        &helper.join(EXACT_SAVE_HELPER_NAME),
        b"not a Windows program",
    )?;
    check(
        validate_exact_save_helper(&helper)
            .err()
            .is_some_and(|e| e.contains("not a Windows executable")),
        "non-MZ exact-save helper was not refused before execution",
    )?;
    write(&helper.join(EXACT_SAVE_HELPER_NAME), b"MZ")?;
    fs::remove_file(helper.join(EXACT_SAVE_LICENSE_NAME)).map_err(|e| e.to_string())?;
    check(
        validate_exact_save_helper(&helper).is_err(),
        "accepted helper without license",
    )?;
    write(&helper.join(EXACT_SAVE_LICENSE_NAME), b"license\n")?;
    write(&package.join("app/narwhal3d/kernel/bin/stale.exe"), b"MZ")?;
    let record = json!({"sha256": sha256_file(&helper.join(EXACT_SAVE_HELPER_NAME))?,
                        "license_sha256": sha256_file(&helper.join(EXACT_SAVE_LICENSE_NAME))?});
    check(
        install_exact_save_helper(&package, &helper, &record).is_err(),
        "installed the helper over existing kernel/bin payload",
    )
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> R<&'a str> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

const USAGE: &str = "usage: windows-release verify <release> --expected-version V --expected-source-revision R [--source-root DIR]
       windows-release assemble --engineering-zip Z --source-root S --source-revision R --source-date-epoch N --version V --launcher L --cdr-core C --cdr-multiversion M --welcome W --native-host N --document-observer-dir O --exact-save-helper-dir H --output-dir D
       windows-release self-check
       windows-release identity <application-core|ui-core|pure-core|platform-core|geometry-core|automation> <dll>
       windows-release app-core-inputs <source> <before|after> <snapshot> [library]
       windows-release stage-observer <source> <native-dir> <app> <observer-dir> <core>";

fn cli(args: &[String]) -> R<()> {
    let command = args.first().map(String::as_str).ok_or(USAGE)?;
    let rest = &args[1..];
    match command {
        "assemble-exact" | "verify-exact" => return crate::windows_exact::cli(command, rest),
        "verify" => {
            let (mut release, mut version, mut revision) = (None, None, None);
            let mut source_root = pure_gate::project_root();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--expected-version" => {
                        version = Some(value(rest, &mut i, "--expected-version")?)
                    }
                    "--expected-source-revision" => {
                        revision = Some(value(rest, &mut i, "--expected-source-revision")?)
                    }
                    "--source-root" => {
                        source_root = PathBuf::from(value(rest, &mut i, "--source-root")?)
                    }
                    x if !x.starts_with("--") && release.is_none() => {
                        release = Some(PathBuf::from(x))
                    }
                    x => return Err(format!("unknown argument: {x}\n{USAGE}")),
                }
                i += 1;
            }
            let (Some(release), Some(version), Some(revision)) = (release, version, revision)
            else {
                return Err(USAGE.into());
            };
            verify_release(
                &release,
                &Expected {
                    version,
                    revision,
                    source_root: &source_root,
                },
            )?;
            println!("verified Narwhal 3D {version} Windows x86_64 prerelease");
        }
        "assemble" => {
            let mut map = std::collections::BTreeMap::new();
            let mut i = 0;
            while i < rest.len() {
                let flag = rest[i].as_str();
                let known = [
                    "--engineering-zip",
                    "--source-root",
                    "--source-revision",
                    "--source-date-epoch",
                    "--version",
                    "--launcher",
                    "--cdr-core",
                    "--cdr-multiversion",
                    "--welcome",
                    "--native-host",
                    "--document-observer-dir",
                    "--exact-save-helper-dir",
                    "--output-dir",
                ];
                if !known.contains(&flag) {
                    return Err(format!("unknown argument: {flag}\n{USAGE}"));
                }
                map.insert(flag, value(rest, &mut i, flag)?.to_owned());
                i += 1;
            }
            if map.len() != 13 {
                return Err("all release assembly arguments are required".into());
            }
            let path = |k: &str| PathBuf::from(&map[k]);
            let args = AssembleArgs {
                engineering_zip: path("--engineering-zip"),
                source_root: path("--source-root"),
                source_revision: map["--source-revision"].clone(),
                source_date_epoch: map["--source-date-epoch"]
                    .parse()
                    .map_err(|_| "--source-date-epoch must be an integer")?,
                version: map["--version"].clone(),
                launcher: path("--launcher"),
                cdr_core: path("--cdr-core"),
                cdr_multiversion: path("--cdr-multiversion"),
                welcome: path("--welcome"),
                native_host: path("--native-host"),
                document_observer_dir: path("--document-observer-dir"),
                exact_save_helper_dir: path("--exact-save-helper-dir"),
                output_dir: path("--output-dir"),
            };
            let (package, archive) = assemble(&args)?;
            println!("{}", package.display());
            println!("{}", archive.display());
        }
        "self-check" => {
            self_check()?;
            println!("windows-release assembler self-check: OK");
        }
        "identity" => {
            let [kind, dll] = rest else {
                return Err(USAGE.into());
            };
            let dll = Path::new(dll);
            let record = match kind.as_str() {
                "application-core" => verify_application_core_identity(dll)?.record(),
                "ui-core" => verify_ui_core_identity(dll)?.record(),
                "pure-core" => pure_core_record(dll)?,
                "platform-core" => verify_platform_core_identity(dll)?.record(),
                "geometry-core" => verify_geometry_core_identity(dll)?.record(),
                "automation" => verify_automation_core_identity(dll)?.record(),
                x => return Err(format!("unknown identity kind: {x}")),
            };
            println!("{record}");
        }
        "app-core-inputs" => match rest {
            [source, mode, snapshot] => {
                application_core_inputs(Path::new(source), mode, Path::new(snapshot), None)?
            }
            [source, mode, snapshot, library] => application_core_inputs(
                Path::new(source),
                mode,
                Path::new(snapshot),
                Some(Path::new(library)),
            )?,
            _ => return Err(USAGE.into()),
        },
        "stage-observer" => {
            let [source, native, app, observer, core] = rest else {
                return Err(USAGE.into());
            };
            let record = stage_observer(
                Path::new(source),
                Path::new(native),
                Path::new(app),
                PLATFORM,
                Some(Path::new(observer)),
                Some(Path::new(core)),
            )?;
            println!("{record}");
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

/// Entry point for `narwhal-source-tools windows-release ...`; returns the exit code.
pub fn main(args: &[String]) -> i32 {
    match cli(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("windows-release: error: {e}");
            2
        }
    }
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
