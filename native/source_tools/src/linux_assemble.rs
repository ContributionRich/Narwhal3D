//! Reproducible Narwhal 3D Linux x86_64 AppImage assembly (formerly
//! `scripts/assemble_linux_release.py`) and the `linux-release` CLI.
use crate::{
    linux_release::*,
    pure_gate,
    windows_assemble::{stage_observer, validate_observer},
    windows_release::APPLICATION_CORE_EXPORTS,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const SOURCE_LOCK_RELATIVE: &str = "packaging/linux-x86_64.lock.json";
pub const NATIVE_RUNTIME_MARKER: &str = ".narwhal3d-native-runtime.json";
pub const OFFICIAL_RUNTIME_MARKERS: [&str; 2] =
    [".narwhal3d-runtime.json", ".narwhal3d-artifact.json"];
pub const EXCLUDED_PACKAGE_FILES: [&str; 1] = [concat!("kernel/brep_", "writer.cpp")];
pub const EXCLUDED_PACKAGE_TREE: &str = "kernel/bin";
/// The exact-save helper ships from an explicit, separately built input, never
/// from the source package (whose kernel/bin tree must stay empty). Without it,
/// OCCT solids fall back to triangulated document stand-ins.
pub const EXACT_SAVE_HELPER_NAME: &str = "brep_writer-linux-x86_64";
pub const EXACT_SAVE_LICENSE_NAME: &str = "openNURBS-LICENSE.txt";
pub const EXACT_SAVE_RELATIVE: &str = "narwhal3d/kernel/bin/brep_writer-linux-x86_64";
pub const EXCLUDED_COMPONENTS: [&str; 1] = ["optional-converters"];
pub const LAUNCH_FILES: [&str; 6] = [
    "bootstrap.py",
    "check_native.py",
    "narwhal3d.desktop.in",
    "narwhal3d-3dm.xml",
    "narwhal3d-project.xml",
    "narwhal3d.png",
];
pub const PACKAGING_FILES: [&str; 5] = [
    "linux-x86_64.lock.json",
    "linux-runtime-libs.lock.json",
    "linux-pdf.lock.json",
    "README.md",
    "NOTICES.md",
];
pub const REQUIRED_LICENSE_FILES: [&str; 17] = [
    "GPL-3.0-or-later.txt",
    "rhino3dm-MIT.txt",
    "OCP-Apache-2.0.txt",
    "LGPL-2.1-or-later.txt",
    "OCCT-exception-1.0.txt",
    "AppImage-MIT.txt",
    "TraceDraw-MIT.txt",
    "TraceDraw-Rust-Dependencies.txt",
    "Native-Rust-Dependencies.txt",
    "PictureTrace-Rust-Dependencies.txt",
    "VectorCraft-MIT.txt",
    "VectorCraft-Apache-2.0.txt",
    "VectorCraft-NOTICE.txt",
    "Library-Rust-Dependencies.txt",
    "CPython-PSF-License.txt",
    "PDF-Poppler-NOTICE.txt",
    "Runtime-Libraries-NOTICE.txt",
];
const VERSION_TOKEN: &str = "__NARWHAL3D_APPIMAGE_VERSION__";
pub const APP_RUN: &str = r#"#!/bin/sh
set -eu
APPDIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
export APPDIR
export NARWHAL3D_APPIMAGE=1
export NARWHAL3D_PACKAGE_FORMAT=appimage
export NARWHAL3D_VERSION=__NARWHAL3D_APPIMAGE_VERSION__
if [ -n "${APPIMAGE:-}" ]; then
    export NARWHAL3D_PACKAGE_PATH="$APPIMAGE"
fi
exec "$APPDIR/usr/lib/narwhal3d/narwhal3d.sh" "$@"
"#;
pub const DESKTOP_ENTRY_TEMPLATE: &str = "[Desktop Entry]
Type=Application
Version=1.0
X-AppImage-Version=__NARWHAL3D_APPIMAGE_VERSION__
Name=Narwhal 3D
GenericName=NURBS CAD
Comment=Precision NURBS computer-aided design
Exec=AppRun %F
Icon=narwhal3d
Terminal=false
Categories=Engineering;Graphics;X-CAD;
Keywords=cad;nurbs;3d;modeling;engineering;design;
StartupNotify=true
StartupWMClass=Narwhal 3D
MimeType=application/x-3dm;
";

pub fn safe_version(version: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9A-Za-z][0-9A-Za-z._-]*$").unwrap())
        .is_match(version)
}
pub fn full_revision(revision: &str) -> bool {
    revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit())
}

fn render(template: &str, version: &str, line: &str, what: &str) -> R<String> {
    let rendered = template.replace(VERSION_TOKEN, version);
    if rendered.contains(VERSION_TOKEN) || rendered.lines().filter(|l| *l == line).count() != 1 {
        return Err(format!(
            "{what} must render exactly one matching {} line",
            if what == "AppRun template" {
                "product-version"
            } else {
                "X-AppImage-Version"
            }
        ));
    }
    Ok(rendered)
}
/// The immutable product version consumed by the native updater.
pub fn render_app_run(version: &str) -> R<String> {
    if !safe_version(version) {
        return Err("unsafe AppImage launcher version".into());
    }
    render(
        APP_RUN,
        version,
        &format!("export NARWHAL3D_VERSION={version}"),
        "AppRun template",
    )
}
/// One immutable desktop version line, rendered before inventory hashing.
pub fn render_desktop_entry(version: &str) -> R<String> {
    if !safe_version(version) {
        return Err("unsafe AppImage desktop version".into());
    }
    render(
        DESKTOP_ENTRY_TEMPLATE,
        version,
        &format!("X-AppImage-Version={version}"),
        "desktop template",
    )
}

pub fn require_regular_file(path: &Path, description: &str) -> R<()> {
    if !is_regular(path) {
        return Err(format!("missing regular {description}: {}", path.display()));
    }
    Ok(())
}

pub fn is_excluded_package_payload(relative: &str) -> bool {
    EXCLUDED_PACKAGE_FILES.contains(&relative)
        || (relative != EXCLUDED_PACKAGE_TREE && under(relative, EXCLUDED_PACKAGE_TREE))
}

/// Reject unsafe entries and broken, external or disallowed symlinks.
pub fn validate_source_tree(root: &Path, description: &str, reject_symlinks: bool) -> R<()> {
    if !root.is_dir() || root.is_symlink() {
        return Err(format!(
            "missing source directory for {description}: {}",
            root.display()
        ));
    }
    let resolved = root.canonicalize().map_err(|e| e.to_string())?;
    for (relative, path, meta) in walk(root)? {
        if relative.split('/').any(|p| FORBIDDEN_PARTS.contains(&p)) {
            return Err(format!("forbidden path in {description}: {relative}"));
        }
        let kind = meta.file_type();
        if kind.is_symlink() {
            if reject_symlinks {
                return Err(format!(
                    "symlink is not allowed in {description}: {relative}"
                ));
            }
            let target = path
                .canonicalize()
                .map_err(|_| format!("broken symlink in {description}: {relative}"))?;
            if !target.starts_with(&resolved) {
                let link = fs::read_link(&path).unwrap_or_default();
                return Err(format!(
                    "symlink escapes {description}: {relative} -> {}",
                    link.display()
                ));
            }
        } else if !(kind.is_file() || kind.is_dir()) {
            return Err(format!("unsafe special entry in {description}: {relative}"));
        }
    }
    Ok(())
}

/// A sanitized public package; private helpers are never silently omitted.
pub fn validate_release_source_package(root: &Path) -> R<()> {
    validate_source_tree(root, "narwhal3d package", false)?;
    for (relative, path, _) in walk(root)? {
        if is_excluded_package_payload(&relative) {
            return Err(format!(
                "excluded private payload is present in source package: narwhal3d/{relative}"
            ));
        }
        if relative == EXCLUDED_PACKAGE_TREE && path.is_symlink() {
            return Err("excluded kernel/bin path must not be a symlink".into());
        }
    }
    Ok(())
}

pub fn locked_artifacts(lock: &Map<String, Value>) -> R<BTreeMap<String, Value>> {
    let artifacts = lock
        .get("artifacts")
        .and_then(Value::as_array)
        .ok_or("artifact lock has no artifacts list")?;
    let mut result = BTreeMap::new();
    for item in artifacts {
        let id = item["id"]
            .as_str()
            .filter(|_| item.is_object())
            .ok_or("artifact lock contains an invalid artifact entry")?;
        if result.contains_key(id) {
            return Err(format!("artifact lock contains duplicate id: {id}"));
        }
        result.insert(id.to_owned(), item.clone());
    }
    let mut ids: Vec<&str> = result.keys().map(String::as_str).collect();
    let mut required = REQUIRED_ARTIFACT_IDS.to_vec();
    ids.sort_unstable();
    required.sort_unstable();
    if ids != required {
        return Err("artifact lock does not contain exactly the required release artifacts".into());
    }
    Ok(result)
}

/// Hash the exact native patch scripts/assets used for a publishable runtime.
pub fn expected_patch_provenance(source_root: &Path) -> R<(Vec<Value>, String)> {
    let mut records = Vec::new();
    let mut pairs = Vec::new();
    for name in sorted_patch_inputs() {
        let path = source_root.join(name);
        require_regular_file(&path, &format!("native patch input {name}"))?;
        let digest = sha256_file(&path)?;
        records.push(json!({"path": name, "sha256": digest}));
        pairs.push((name.to_owned(), digest));
    }
    Ok((records, patch_aggregate(&pairs)))
}

pub struct LockedRuntime {
    pub artifacts: BTreeMap<String, Value>,
    pub lock_sha: String,
    pub marker: Map<String, Value>,
    pub glibc: (u32, u32),
}

/// Exact native runtime provenance; the locked official runtime is dev-only.
pub fn validate_lock_and_runtime(
    lock_path: &Path,
    runtime_dir: &Path,
    source_root: &Path,
    host: &dyn Host,
) -> R<LockedRuntime> {
    require_regular_file(lock_path, "artifact lock")?;
    let raw = fs::read(lock_path).map_err(|e| e.to_string())?;
    let lock_sha = format!("{:x}", Sha256::digest(&raw));
    let lock = read_json_object(lock_path, "artifact lock")?;
    if lock.get("schema") != Some(&json!(1))
        || lock.get("product") != Some(&json!(PRODUCT))
        || lock.get("platform") != Some(&json!(PLATFORM))
    {
        return Err("artifact lock identity is not the supported Narwhal 3D Linux lock".into());
    }
    if lock.get("runtime") != Some(&development_runtime()) {
        return Err("locked official runtime must remain explicitly development-only".into());
    }
    let artifacts = locked_artifacts(&lock)?;
    validate_source_tree(runtime_dir, "native Narwhal runtime", false)?;
    let (glibc, _) = scan_runtime_glibc(runtime_dir, host)?;
    for official in OFFICIAL_RUNTIME_MARKERS {
        if fs::symlink_metadata(runtime_dir.join(official)).is_ok() {
            return Err(format!(
                "official development runtime marker is forbidden in release runtime: {official}"
            ));
        }
    }
    let binary = runtime_dir.join("blender");
    let python = runtime_dir.join("5.2/python/bin/python3.13");
    require_regular_file(&binary, "native Narwhal executable")?;
    require_regular_file(&python, "native bundled CPython 3.13")?;
    let exec = |p: &Path| fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
    if !exec(&binary) || !exec(&python) {
        return Err("native Narwhal executable and bundled CPython must be executable".into());
    }
    let marker = read_json_object(
        &runtime_dir.join(NATIVE_RUNTIME_MARKER),
        "native runtime provenance marker",
    )?;
    if marker.contains_key("source_date_epoch") {
        return Err("native runtime marker uses deprecated ambiguous source_date_epoch".into());
    }
    let Some(epoch) = marker.get(RUNTIME_BUILD_EPOCH_KEY) else {
        return Err("native runtime marker lacks build_source_date_epoch".into());
    };
    validate_optional_epoch(epoch, "native build_source_date_epoch")?;
    if !marker
        .get("build_timestamp_utc")
        .and_then(Value::as_str)
        .is_some_and(|s| s.ends_with('Z'))
    {
        return Err("native runtime marker has an invalid build_timestamp_utc".into());
    }
    let (inputs, aggregate) = expected_patch_provenance(source_root)?;
    for (key, value) in [
        ("schema", json!(1)),
        ("product", json!(PRODUCT)),
        ("platform", json!(PLATFORM)),
        ("runtime_flavor", json!(RUNTIME_FLAVOR)),
        ("blender_version", json!(BLENDER_VERSION)),
        ("blender_source_commit", json!(BLENDER_SOURCE_COMMIT)),
        ("patch_inputs", json!(inputs)),
        ("patch_aggregate_sha256", json!(aggregate)),
    ] {
        if marker.get(key) != Some(&value) {
            return Err(format!(
                "native runtime marker field {key:?} does not match release inputs"
            ));
        }
    }
    if marker.get("binary_sha256") != Some(&json!(sha256_file(&binary)?)) {
        return Err("native runtime binary hash does not match its provenance marker".into());
    }
    let banner = version_of(&binary, host, None, None)
        .map_err(|e| format!("cannot execute native Narwhal runtime: {e}"))?;
    let first = banner.lines().next().unwrap_or("").to_owned();
    if !first.starts_with("Narwhal 3D 5.2.2") {
        return Err(format!(
            "native runtime version banner is not Narwhal 3D 5.2.2: {first:?}"
        ));
    }
    if marker.get("version_first_line") != Some(&json!(first)) {
        return Err("native runtime version banner differs from provenance marker".into());
    }
    for (bytes, message) in [
        (
            RUNTIME_MARKERS[3],
            "native runtime binary lacks the Narwhal title marker",
        ),
        (
            RUNTIME_MARKERS[4],
            "native runtime binary lacks the Narwhal quit marker",
        ),
        (
            RUNTIME_MARKERS[0],
            "native runtime binary lacks the host-core pilot marker",
        ),
        (
            RUNTIME_MARKERS[1],
            "native runtime binary lacks the native startup hook marker",
        ),
        (
            RUNTIME_MARKERS[2],
            "native runtime binary lacks the native painter marker",
        ),
    ] {
        if !binary_contains(&binary, bytes)? {
            return Err(message.into());
        }
    }
    probe_dependencies(&python, None, None, host).map_err(|e| format!("native runtime {e}"))?;
    Ok(LockedRuntime {
        artifacts,
        lock_sha,
        marker,
        glibc,
    })
}

/// The provided appimagetool must be the exact locked executable.
pub fn validate_appimagetool(path: &Path, artifacts: &BTreeMap<String, Value>) -> R<()> {
    require_regular_file(path, "appimagetool")?;
    if !appimagetool_entry_ok(&artifacts["appimagetool"]) {
        return Err("appimagetool lock entry does not match the supported 1.9.1 artifact".into());
    }
    let actual = sha256_file(path)?;
    if actual != APPIMAGETOOL_SHA256 {
        return Err(format!(
            "appimagetool SHA-256 mismatch: expected {APPIMAGETOOL_SHA256}, got {actual}"
        ));
    }
    if fs::metadata(path)
        .map_err(|e| e.to_string())?
        .permissions()
        .mode()
        & 0o111
        == 0
    {
        return Err(format!(
            "locked appimagetool is not executable: {}",
            path.display()
        ));
    }
    Ok(())
}

/// The exact locked type2 runtime used to make the AppImage.
pub fn validate_appimage_runtime(path: &Path, artifacts: &BTreeMap<String, Value>) -> R<()> {
    require_regular_file(path, "AppImage type2 runtime")?;
    if !artifacts
        .get("appimage-runtime")
        .is_some_and(appimage_runtime_entry_ok)
    {
        return Err(
            "AppImage runtime lock entry does not match required type2 runtime 20251108".into(),
        );
    }
    let actual = sha256_file(path)?;
    if actual != APPIMAGE_RUNTIME_SHA256 {
        return Err(format!(
            "AppImage runtime SHA-256 mismatch: expected {APPIMAGE_RUNTIME_SHA256}, got {actual}"
        ));
    }
    Ok(())
}

/// A small RGBA PNG: one opaque disc on a transparent background.
pub fn disc_png(size: u32, radius: f64) -> Vec<u8> {
    use std::io::Write;
    let mut rows = Vec::new();
    let centre = (size as f64 - 1.0) / 2.0;
    for y in 0..size {
        rows.push(0u8);
        for x in 0..size {
            let (dx, dy) = (x as f64 - centre, y as f64 - centre);
            rows.extend(if dx * dx + dy * dy <= radius * radius {
                [20, 20, 20, 255]
            } else {
                [0, 0, 0, 0]
            });
        }
    }
    let chunk = |kind: &[u8], data: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc.sum().to_be_bytes());
        out
    };
    let mut header = size.to_be_bytes().to_vec();
    header.extend_from_slice(&size.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&rows).unwrap();
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(chunk(b"IHDR", &header));
    png.extend(chunk(b"IDAT", &encoder.finish().unwrap()));
    png.extend(chunk(b"IEND", b""));
    png
}

/// The packaged TracePicture helper must trace a real image to one closed cut
/// (a release once shipped without it; presence is not enough).
pub fn probe_picture_trace(tracer: &Path, host: &dyn Host) -> R<Value> {
    let scratch = Scratch::new(&std::env::temp_dir(), "narwhal-trace-probe-")?;
    let image = scratch.0.join("disc.png");
    fs::write(&image, disc_png(48, 16.0)).map_err(|e| e.to_string())?;
    let args: Vec<String> = [
        tracer.to_string_lossy().as_ref(),
        image.to_string_lossy().as_ref(),
        "--dpi",
        "72",
        "--offset-in",
        "0",
        "--format",
        "json",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let result: Value = run_checked(host, &args, None, None, 60)
        .and_then(|o| serde_json::from_str(&o.stdout).map_err(|e| e.to_string()))
        .map_err(|e| format!("bundled picture tracer cannot trace: {e}"))?;
    let loops = result["loops"].as_array();
    let good = loops.is_some_and(|l| {
        l.len() == 1
            && l[0]["closed"].as_bool() == Some(true)
            && l[0]["nodes"].as_array().is_some_and(|n| n.len() >= 4)
    });
    if !good {
        let text: String = result.to_string().chars().take(200).collect();
        return Err(format!(
            "bundled picture tracer returned no closed cut: {text}"
        ));
    }
    let loops = loops.unwrap();
    Ok(json!({"loops": loops.len(), "nodes": loops[0]["nodes"].as_array().unwrap().len()}))
}

/// Load one component with only the bundled OCCT DSO directory on its path.
pub fn probe_native_library_abi(
    path: &Path,
    symbol: &str,
    expected: u64,
    occt: &Path,
    required_exports: &[String],
    host: &dyn Host,
) -> R<u64> {
    if !occt.is_dir() || occt.is_symlink() {
        return Err(format!(
            "bundled OCCT library directory is missing or symlinked: {}",
            occt.display()
        ));
    }
    let mut env = os_env();
    env.insert(
        "LD_LIBRARY_PATH".into(),
        occt.to_string_lossy().into_owned(),
    );
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let spec = (
        "abi".to_string(),
        path.to_path_buf(),
        symbol.to_string(),
        required_exports.to_vec(),
    );
    let actual = host
        .abi_probe(&[spec], &env)
        .and_then(|v| {
            v["abi"]
                .as_u64()
                .ok_or_else(|| format!("no ABI reported: {v}"))
        })
        .map_err(|e| format!("cannot verify {name} ABI: {e}"))?;
    if actual != expected {
        return Err(format!("{name} ABI must be {expected}, got {actual}"));
    }
    Ok(actual)
}

/// The document-core artifact directory, admitted by its own verifier.
pub fn verify_document_core(artifacts: &Path, host: &dyn Host) -> R<Value> {
    let verifier = pure_gate::project_root().join("scripts/verify_document_core.py");
    run_checked(
        host,
        &[
            "python3".into(),
            "-I".into(),
            "-B".into(),
            verifier.to_string_lossy().into_owned(),
            artifacts.to_string_lossy().into_owned(),
        ],
        None,
        None,
        300,
    )?;
    Ok(Value::Object(read_json_object(
        &artifacts.join("document-core-manifest.json"),
        "document-core manifest",
    )?))
}

pub fn validate_native_components(
    directory: &Path,
    document_core_artifacts: &Path,
    occt: &Path,
    host: &dyn Host,
) -> R<Map<String, Value>> {
    if !directory.is_dir() || directory.is_symlink() {
        return Err(format!(
            "native component directory is missing or symlinked: {}",
            directory.display()
        ));
    }
    let document = verify_document_core(document_core_artifacts, host)
        .map_err(|e| format!("document-core artifacts are not source-bound: {e}"))?;
    let linux: Vec<&Value> = document["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["platform"] == json!(PLATFORM))
        .collect();
    if linux.len() != 1 {
        return Err("document-core artifact manifest lacks one Linux record".into());
    }
    let mut records = Map::new();
    for name in NATIVE_COMPONENTS {
        let path = directory.join(name);
        require_regular_file(&path, &format!("native component {name}"))?;
        let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
        if !name.ends_with(".so") && meta.permissions().mode() & 0o111 == 0 {
            return Err(format!("native component is not executable: {name}"));
        }
        records.insert(
            name.into(),
            json!({"size": meta.len(), "sha256": sha256_file(&path)?}),
        );
    }
    let document_record = &records["narwhal-document-core"];
    if document_record["sha256"] != linux[0]["sha256"]
        || document_record["size"] != linux[0]["size"]
    {
        return Err("packaged document core differs from source-bound Linux artifact".into());
    }
    records["narwhal-document-core"]["source_aggregate_sha256"] =
        document["source_aggregate_sha256"].clone();
    let welcome = fs::read(directory.join("narwhal-welcome")).map_err(|e| e.to_string())?;
    if !WELCOME_MARKERS
        .iter()
        .all(|m| crate::windows_release::contains(&welcome, m))
    {
        return Err(
            "native welcome executable lacks its runtime/bootstrap request contract".into(),
        );
    }
    records["narwhal-welcome"]["launch_contract"] = json!(1);
    probe_supervisor_memory(&directory.join("narwhal-converter-supervisor"), host)
        .map_err(|e| format!("native {e}"))?;
    records["narwhal-converter-supervisor"]["memory_limit_probe_mib"] = json!(64);
    let (required_glibc, _) = scan_runtime_glibc(directory, host)?;
    native_abi_records(directory, occt, &mut records, host)?;
    pure_core_records(directory, &mut records, host)?;
    let protocol = version_of(
        &directory.join("narwhal-cdr-multiversion"),
        host,
        None,
        None,
    )
    .map_err(|e| format!("cannot execute bundled multi-version CDR reader: {e}"))?;
    let protocol = protocol.trim();
    if protocol != CDR_MULTIVERSION_PROTOCOL {
        return Err(format!("wrong multi-version CDR protocol: {protocol:?}"));
    }
    records["narwhal-cdr-multiversion"]["protocol"] = json!(protocol);
    let document_version =
        version_of(&directory.join("narwhal-document-core"), host, None, None)
            .map_err(|e| format!("cannot execute bundled Narwhal document core: {e}"))?;
    let document_version = document_version.trim();
    if document_version != DOCUMENT_CORE_PROTOCOL {
        return Err(format!(
            "wrong Narwhal document-core protocol: {document_version:?}"
        ));
    }
    records["narwhal-document-core"]["protocol"] = json!(document_version);
    let library = version_of(&directory.join("narwhal-library-core"), host, None, None)?;
    if library.trim() != "narwhal-library-core 1" {
        return Err("unsupported Library helper protocol".into());
    }
    records["narwhal-library-core"]["protocol"] = json!(library.trim());
    records["narwhal-picture-trace"]["trace_probe"] =
        probe_picture_trace(&directory.join("narwhal-picture-trace"), host)?;
    records.insert("required_glibc".into(), json!(format_glibc(required_glibc)));
    Ok(records)
}

/// Executed ABI evidence for every native library (assembler side).
pub fn native_abi_records(
    directory: &Path,
    occt: &Path,
    records: &mut Map<String, Value>,
    host: &dyn Host,
) -> R<()> {
    for (name, symbol, abi) in NATIVE_LIBRARY_ABIS {
        records[name]["abi"] = json!(probe_native_library_abi(
            &directory.join(name),
            symbol,
            abi,
            occt,
            &[],
            host
        )?);
    }
    let application = directory.join("libnarwhal_application_core.so");
    let exports = strings(&APPLICATION_CORE_EXPORTS);
    records["libnarwhal_application_core.so"]["history_abi"] = json!(probe_native_library_abi(
        &application,
        "narwhal_history_abi",
        APPLICATION_CORE_HISTORY_ABI,
        occt,
        &exports,
        host
    )?);
    for kind in ["load", "save"] {
        probe_native_library_abi(
            &application,
            &format!("narwhal_{kind}_jobs_abi"),
            1,
            occt,
            &[],
            host,
        )?;
    }
    for (key, symbol) in [
        ("runtime_hash_abi", "narwhal_runtime_hash_abi"),
        ("clipboard_envelope_abi", "narwhal_clipboard_envelope_abi"),
    ] {
        records["libnarwhal_application_core.so"][key] = json!(probe_native_library_abi(
            &application,
            symbol,
            1,
            occt,
            &[],
            host
        )?);
    }
    records["libnarwhal_application_core.so"]["exports"] = json!(exports);
    Ok(())
}

/// Every semantic pure-core probe; the parser identity joins the record.
pub fn pure_core_records(
    directory: &Path,
    records: &mut Map<String, Value>,
    host: &dyn Host,
) -> R<()> {
    let pure = directory.join("libnarwhal_pure_core.so");
    for name in PURE_CORE_PROBES {
        let identity = host.pure_probe(name, &pure, None)?;
        if name == "PURE_CORE_PARSE_PROBE" {
            for (key, value) in identity.as_object().into_iter().flatten() {
                records["libnarwhal_pure_core.so"][key] = value.clone();
            }
        }
    }
    Ok(())
}

/// Admit the separately built exact-save helper and its openNURBS license.
pub fn validate_exact_save_helper(directory: &Path, host: &dyn Host) -> R<Value> {
    if !directory.is_dir() || directory.is_symlink() {
        return Err(format!(
            "exact-save helper directory is missing or symlinked: {}",
            directory.display()
        ));
    }
    let helper = directory.join(EXACT_SAVE_HELPER_NAME);
    let license = directory.join(EXACT_SAVE_LICENSE_NAME);
    require_regular_file(&helper, "exact-save helper")?;
    require_regular_file(&license, "exact-save helper openNURBS license")?;
    if fs::metadata(&helper)
        .map_err(|e| e.to_string())?
        .permissions()
        .mode()
        & 0o111
        == 0
    {
        return Err("exact-save helper is not executable".into());
    }
    let answer = version_of(&helper, host, None, None)
        .map_err(|e| format!("cannot execute exact-save helper: {e}"))?
        .trim()
        .to_owned();
    if answer != EXACT_SAVE_PROTOCOL && !answer.starts_with(&format!("{EXACT_SAVE_PROTOCOL} ")) {
        return Err(format!("wrong exact-save helper protocol: {answer:?}"));
    }
    let (glibc, _) = scan_runtime_glibc(directory, host)?;
    if glibc > MAX_HOST_GLIBC {
        return Err(format!(
            "exact-save helper requires GLIBC_{}",
            format_glibc(glibc)
        ));
    }
    Ok(
        json!({"size": fs::metadata(&helper).map_err(|e| e.to_string())?.len(),
              "sha256": sha256_file(&helper)?, "protocol": answer,
              "license_sha256": sha256_file(&license)?}),
    )
}

pub fn copy_file(source: &Path, target: &Path, description: &str) -> R<()> {
    require_regular_file(source, description)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::copy(source, target).map_err(|e| format!("{}: {e}", source.display()))?;
    Ok(())
}

/// `shutil.copytree(symlinks=True)`: links stay links, directory modes are kept,
/// and Python bytecode caches are optionally skipped.
pub fn copy_tree(source: &Path, target: &Path, skip_bytecode: bool) -> R<()> {
    if fs::symlink_metadata(target).is_ok() {
        return Err(format!("copy target exists: {}", target.display()));
    }
    fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let mut entries: Vec<_> = fs::read_dir(source)
        .map_err(|e| format!("{}: {e}", source.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if skip_bytecode
            && (text == "__pycache__" || text.ends_with(".pyc") || text.ends_with(".pyo"))
        {
            continue;
        }
        let (from, to) = (entry.path(), target.join(&name));
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_symlink() {
            let link = fs::read_link(&from).map_err(|e| e.to_string())?;
            std::os::unix::fs::symlink(link, &to).map_err(|e| e.to_string())?;
        } else if kind.is_dir() {
            copy_tree(&from, &to, skip_bytecode)?;
        } else {
            fs::copy(&from, &to).map_err(|e| format!("{}: {e}", from.display()))?;
        }
    }
    let mode = fs::metadata(source)
        .map_err(|e| e.to_string())?
        .permissions()
        .mode();
    fs::set_permissions(target, fs::Permissions::from_mode(mode & 0o7777))
        .map_err(|e| e.to_string())
}

/// A sorted cryptographic AppDir inventory, excluding the manifest itself.
pub fn inventory(appdir: &Path) -> R<Vec<Value>> {
    let mut entries = Vec::new();
    for (relative, path, meta) in walk(appdir)? {
        if relative == MANIFEST_RELATIVE {
            continue;
        }
        let mut entry = json!({"path": relative, "mode": mode_text(&meta)});
        let kind = meta.file_type();
        if kind.is_symlink() {
            entry["type"] = json!("symlink");
            entry["target"] = json!(fs::read_link(&path)
                .map_err(|e| e.to_string())?
                .to_string_lossy());
        } else if kind.is_dir() {
            entry["type"] = json!("directory");
        } else if kind.is_file() {
            entry["type"] = json!("file");
            entry["size"] = json!(meta.size());
            entry["sha256"] = json!(sha256_file(&path)?);
        } else {
            return Err(format!(
                "unsupported filesystem entry in AppDir: {relative}"
            ));
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// Reject forbidden names, unsafe entries and links escaping the AppDir.
pub fn validate_appdir_paths(appdir: &Path) -> R<()> {
    let root = appdir.canonicalize().map_err(|e| e.to_string())?;
    let tools = format!("{APP_ROOT_RELATIVE}/tools");
    let runtime = format!("{APP_ROOT_RELATIVE}/{RUNTIME_RELATIVE}");
    for (relative, path, meta) in walk(appdir)? {
        if relative.split('/').any(|p| FORBIDDEN_PARTS.contains(&p)) {
            return Err(format!("forbidden private path entered AppDir: {relative}"));
        }
        if under(&relative, &tools) && relative != tools && !under(&relative, &runtime) {
            return Err(format!(
                "unexpected tools payload entered AppDir: {relative}"
            ));
        }
        let kind = meta.file_type();
        if kind.is_symlink() {
            let target = fs::read_link(&path).map_err(|e| e.to_string())?;
            let text = target.to_string_lossy();
            if target.is_absolute() {
                return Err(format!(
                    "absolute symlink entered AppDir: {relative} -> {text}"
                ));
            }
            let resolved = path
                .canonicalize()
                .map_err(|_| format!("broken symlink entered AppDir: {relative} -> {text}"))?;
            if !resolved.starts_with(&root) {
                return Err(format!(
                    "escaping symlink entered AppDir: {relative} -> {text}"
                ));
            }
        } else if !(kind.is_file() || kind.is_dir()) {
            return Err(format!("unsafe special entry entered AppDir: {relative}"));
        }
    }
    Ok(())
}

/// Set access and modification times without following symlinks.
fn set_times_nofollow(path: &Path, epoch: i64) -> R<()> {
    use std::os::unix::ffi::OsStrExt;
    #[repr(C)]
    struct Timespec {
        seconds: i64,
        nanoseconds: i64,
    }
    unsafe extern "C" {
        fn utimensat(
            dirfd: i32,
            path: *const std::ffi::c_char,
            times: *const Timespec,
            flags: i32,
        ) -> i32;
    }
    const AT_FDCWD: i32 = -100;
    const AT_SYMLINK_NOFOLLOW: i32 = 0x100;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let times = [
        Timespec {
            seconds: epoch,
            nanoseconds: 0,
        },
        Timespec {
            seconds: epoch,
            nanoseconds: 0,
        },
    ];
    // SAFETY: valid NUL-terminated path and a two-element timespec array.
    if unsafe { utimensat(AT_FDCWD, c.as_ptr(), times.as_ptr(), AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(format!(
            "cannot set times of {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}
/// Normalize AppDir timestamps before invoking appimagetool.
pub fn normalize_mtimes(root: &Path, epoch: i64) -> R<()> {
    set_times_nofollow(root, epoch)?;
    for (_, path, _) in walk(root)? {
        set_times_nofollow(&path, epoch)?;
    }
    Ok(())
}

/// The offline appimagetool command with an explicit locked runtime.
pub fn appimagetool_command(
    tool: &Path,
    runtime: &Path,
    appdir: &Path,
    appimage: &Path,
) -> Vec<String> {
    let p = |p: &Path| p.to_string_lossy().into_owned();
    vec![
        p(tool),
        "--appimage-extract-and-run".into(),
        "--runtime-file".into(),
        p(runtime),
        "--mksquashfs-opt=-processors".into(),
        "--mksquashfs-opt=4".into(),
        "--mksquashfs-opt=-mem".into(),
        "--mksquashfs-opt=512M".into(),
        p(appdir),
        p(appimage),
    ]
}

/// Build through the locked appimagetool/runtime without FUSE or network fallback.
pub fn invoke_appimagetool(
    tool: &Path,
    runtime: &Path,
    appdir: &Path,
    appimage: &Path,
    version: &str,
    epoch: i64,
) -> R<()> {
    let command = appimagetool_command(tool, runtime, appdir, appimage);
    let status = std::process::Command::new(&command[0])
        .args(&command[1..])
        .current_dir(appimage.parent().unwrap_or(Path::new(".")))
        .envs([
            ("APPIMAGE_EXTRACT_AND_RUN", "1"),
            ("ARCH", "x86_64"),
            ("LC_ALL", "C"),
            ("SOURCE_DATE_EPOCH", &epoch.to_string()),
            ("TZ", "UTC"),
            ("VERSION", version),
        ])
        .status()
        .map_err(|e| format!("locked appimagetool failed: {e}"))?;
    if !status.success() {
        return Err(format!("locked appimagetool failed: {status}"));
    }
    require_regular_file(appimage, "AppImage output")?;
    if fs::metadata(appimage).map_err(|e| e.to_string())?.len() == 0 {
        return Err("appimagetool produced an empty AppImage".into());
    }
    fs::set_permissions(appimage, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
}

/// Transport only: the snapshot-package tool owns SDK pins and export admission.
pub fn sdk_tool(action: &str, build: &Path, extra: &[String], host: &dyn Host) -> R<()> {
    let root = pure_gate::project_root();
    let mut args: Vec<String> = [
        "cargo",
        "run",
        "--offline",
        "--quiet",
        "--manifest-path",
        &root
            .join("native/source_tools/Cargo.toml")
            .to_string_lossy(),
        "--target-dir",
        &root
            .join("artifacts/snapshot-packaging-target")
            .to_string_lossy(),
        "--bin",
        "snapshot-package",
        "--",
        action,
        &build.to_string_lossy(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.extend(extra.iter().cloned());
    run_checked(host, &args, None, None, 120)
        .map(|_| ())
        .map_err(|e| format!("SDK source verification failed: {e}"))
}

pub struct StageInputs<'a> {
    pub source_root: &'a Path,
    pub app_root: &'a Path,
    pub runtime_dir: &'a Path,
    pub native_dir: &'a Path,
    pub exact_save_dir: &'a Path,
    pub pdf_dir: &'a Path,
    /// Stage the source-bound document observer pair (present in the checkout).
    pub observed: bool,
}

/// Copy the licenses, runtime, both native slots, the PDF bundle, the observer
/// pair and the exact-save helper into an application root.
pub fn stage_native_payload(
    inputs: &StageInputs,
    pdf_record: &Value,
    exact_save_record: &Value,
    host: &dyn Host,
) -> R<Option<Value>> {
    let StageInputs {
        source_root,
        app_root,
        runtime_dir,
        native_dir,
        exact_save_dir,
        pdf_dir,
        observed,
    } = *inputs;
    copy_file(
        &source_root.join("native/application_core/OPENNURBS_LICENSE"),
        &app_root.join("licenses/application_core-OPENNURBS.txt"),
        "application-core openNURBS ordinal mapping license",
    )?;
    copy_file(
        &exact_save_dir.join(EXACT_SAVE_LICENSE_NAME),
        &app_root.join("licenses").join(EXACT_SAVE_LICENSE_NAME),
        "exact-save helper openNURBS license",
    )?;
    fs::DirBuilder::new()
        .mode(0o755)
        .create(app_root.join("tools"))
        .map_err(|e| e.to_string())?;
    copy_tree(runtime_dir, &app_root.join(RUNTIME_RELATIVE), false)?;
    let native_target = app_root.join(NATIVE_COMPONENT_RELATIVE);
    mkdir(&native_target)?;
    for name in NATIVE_COMPONENTS {
        copy_file(
            &native_dir.join(name),
            &native_target.join(name),
            &format!("native component {name}"),
        )?;
    }
    let staged_pdf = host.pdf(json!({"root": source_root.to_string_lossy(),
        "action": "stage", "directory": pdf_dir.to_string_lossy(),
        "destination": native_target.to_string_lossy()}))?;
    if &staged_pdf != pdf_record {
        return Err("PDF renderer changed during assembly".into());
    }
    let packaged = app_root.join("narwhal3d/native");
    fs::create_dir_all(&packaged).map_err(|e| e.to_string())?;
    for name in PACKAGED_ACCELERATORS {
        copy_file(
            &native_dir.join(name),
            &packaged.join(name),
            &format!("packaged accelerator {name}"),
        )?;
    }
    let observer = if observed {
        Some(stage_observer(
            source_root,
            native_dir,
            app_root,
            PLATFORM,
            None,
            None,
        )?)
    } else {
        None
    };
    let helper = app_root.join(EXACT_SAVE_RELATIVE);
    copy_file(
        &exact_save_dir.join(EXACT_SAVE_HELPER_NAME),
        &helper,
        "exact-save helper",
    )?;
    if json!(sha256_file(&helper)?) != exact_save_record["sha256"] {
        return Err("packaged exact-save helper differs from its verified input".into());
    }
    Ok(observer)
}

#[derive(Debug)]
pub struct AssembleArgs {
    pub version: String,
    pub source_revision: String,
    pub source_date_epoch: i64,
    pub source_root: PathBuf,
    pub sdk_source: String,
    pub sdk_build: PathBuf,
    pub runtime_dir: PathBuf,
    pub native_components_dir: PathBuf,
    pub pdf_renderer_dir: PathBuf,
    pub document_core_artifacts: PathBuf,
    pub exact_save_helper_dir: PathBuf,
    pub runtime_libs_dir: PathBuf,
    pub appimagetool: PathBuf,
    pub appimage_runtime: PathBuf,
    pub output_dir: PathBuf,
}

fn resolve(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        std::env::current_dir()
            .map(|d| d.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    })
}
fn mkdir(path: &Path) -> R<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .map_err(|e| format!("{}: {e}", path.display()))
}
/// Rebuild every object in key order so the manifest is canonical.
fn sorted(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let ordered: BTreeMap<String, Value> =
                map.into_iter().map(|(k, v)| (k, sorted(v))).collect();
            Value::Object(ordered.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

pub fn assemble(args: &AssembleArgs, host: &dyn Host) -> R<(PathBuf, PathBuf, PathBuf)> {
    if !safe_version(&args.version) {
        return Err(
            "--version must contain only letters, digits, dots, underscores, and hyphens".into(),
        );
    }
    validate_preview_version(&args.version)?;
    if !full_revision(&args.source_revision) {
        return Err("--source-revision must be a full 40-hex Git revision".into());
    }
    if args.source_date_epoch < 0 {
        return Err("--source-date-epoch must be non-negative".into());
    }
    let source_root = resolve(&args.source_root);
    if args.sdk_source != "stock" {
        return Err("snapshot SDK is not release-qualified; packaging evidence does not authorize runtime publication".into());
    }
    let runtime_dir = resolve(&args.runtime_dir);
    sdk_tool(
        "verify-stock",
        &resolve(&args.sdk_build),
        &[
            runtime_dir
                .join("5.2/python/lib/python3.13/site-packages")
                .to_string_lossy()
                .into_owned(),
            runtime_dir
                .join("5.2/python/bin/python3.13")
                .to_string_lossy()
                .into_owned(),
        ],
        host,
    )?;
    let appimagetool = resolve(&args.appimagetool);
    let appimage_runtime = resolve(&args.appimage_runtime);
    let output_dir = resolve(&args.output_dir);
    let native_dir = resolve(&args.native_components_dir);
    let exact_save_dir = resolve(&args.exact_save_helper_dir);
    let pdf_dir = resolve(&args.pdf_renderer_dir);
    if !source_root.is_dir() {
        return Err(format!(
            "source root does not exist: {}",
            source_root.display()
        ));
    }
    let locked = validate_lock_and_runtime(
        &source_root.join(SOURCE_LOCK_RELATIVE),
        &runtime_dir,
        &source_root,
        host,
    )?;
    validate_appimagetool(&appimagetool, &locked.artifacts)?;
    validate_appimage_runtime(&appimage_runtime, &locked.artifacts)?;
    // Rust owns PDF source/license/hash/ELF admission.
    let pdf_record = host.pdf(
        json!({"root": source_root.to_string_lossy(), "action": "verify",
        "directory": pdf_dir.to_string_lossy()}),
    )?;
    let occt = runtime_dir.join(OCCT_LIB_RELATIVE);
    let mut native_records = validate_native_components(
        &native_dir,
        &resolve(&args.document_core_artifacts),
        &occt,
        host,
    )?;
    let exact_save_record = validate_exact_save_helper(&exact_save_dir, host)?;
    let runtime_libs_dir = resolve(&args.runtime_libs_dir);
    let runtime_libs_record = crate::runtime_libs::verify_dir(&source_root, &runtime_libs_dir)?;
    let observed = source_root
        .join("narwhal3d/native_document_observer.py")
        .is_file();
    if observed {
        validate_observer(&source_root, &native_dir, PLATFORM, None, None)?;
    }
    let ui_source = verify_ui_core_source(&native_dir, &source_root, "libnarwhal_ui_core.so")?;
    let ui = &mut native_records["libnarwhal_ui_core.so"];
    ui["source_inputs"] = ui_source["inputs"].clone();
    let identity = host.ui_core_probe(&native_dir.join("libnarwhal_ui_core.so"), None)?;
    for (key, value) in identity.as_object().into_iter().flatten() {
        ui[key] = value.clone();
    }
    let geometry_source = host.geometry(json!({"action": "verify_source",
        "directory": native_dir.to_string_lossy(), "geometry_root": source_root.to_string_lossy(),
        "library_name": "libnarwhal_geometry_core.so"}))?;
    let mut env = os_env();
    env.insert(
        "LD_LIBRARY_PATH".into(),
        occt.to_string_lossy().into_owned(),
    );
    env.insert(
        "NARWHAL3D_BREP_WRITER".into(),
        exact_save_dir
            .join(EXACT_SAVE_HELPER_NAME)
            .to_string_lossy()
            .into_owned(),
    );
    env.insert(
        "NARWHAL_CONVERTER_SUPERVISOR".into(),
        native_dir
            .join("narwhal-converter-supervisor")
            .to_string_lossy()
            .into_owned(),
    );
    env.insert("PYTHONDONTWRITEBYTECODE".into(), "1".into());
    let geometry_probe = host.geometry(json!({"action": "probe",
        "library": native_dir.join("libnarwhal_geometry_core.so").to_string_lossy(),
        "python": runtime_dir.join("5.2/python/bin/python3.13").to_string_lossy(),
        "probe_root": source_root.to_string_lossy(), "environment": env}))?;
    let geometry = &mut native_records["libnarwhal_geometry_core.so"];
    geometry["source_inputs"] = geometry_source["inputs"].clone();
    geometry["geometry_core"] = geometry_probe;

    let launcher = source_root.join("narwhal3d.sh");
    let package = source_root.join("narwhal3d");
    let licenses = source_root.join("licenses");
    require_regular_file(&launcher, "Narwhal 3D launcher")?;
    require_regular_file(&source_root.join("LICENSE"), "project LICENSE")?;
    require_regular_file(
        &source_root.join("THIRD_PARTY_NOTICES"),
        "project THIRD_PARTY_NOTICES",
    )?;
    validate_release_source_package(&package)?;
    validate_source_tree(&licenses, "project licenses", true)?;
    for name in REQUIRED_LICENSE_FILES {
        require_regular_file(
            &licenses.join(name),
            &format!("required license text {name}"),
        )?;
    }
    for name in LAUNCH_FILES {
        require_regular_file(
            &source_root.join("launch").join(name),
            &format!("launch asset {name}"),
        )?;
    }
    for name in PACKAGING_FILES {
        require_regular_file(
            &source_root.join("packaging").join(name),
            &format!("packaging file {name}"),
        )?;
    }
    let appdir = output_dir.join(format!("Narwhal_3D-{}-x86_64.AppDir", args.version));
    let appimage = output_dir.join(format!("Narwhal_3D-{}-x86_64.AppImage", args.version));
    let checksum = output_dir.join(format!(
        "{}.sha256",
        appimage.file_name().unwrap().to_string_lossy()
    ));
    fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;
    for path in [&appdir, &appimage, &checksum] {
        if fs::symlink_metadata(path).is_ok() {
            return Err(format!(
                "output already exists; refusing to overwrite: {}",
                path.display()
            ));
        }
    }
    let mut build = || -> R<()> {
        fs::DirBuilder::new()
            .mode(0o755)
            .create(&appdir)
            .map_err(|e| e.to_string())?;
        let app_root = appdir.join(APP_ROOT_RELATIVE);
        mkdir(&app_root)?;
        let app_run = appdir.join("AppRun");
        fs::write(&app_run, render_app_run(&args.version)?).map_err(|e| e.to_string())?;
        fs::set_permissions(&app_run, fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
        let desktop = appdir.join("narwhal3d.desktop");
        fs::write(&desktop, render_desktop_entry(&args.version)?).map_err(|e| e.to_string())?;
        fs::set_permissions(&desktop, fs::Permissions::from_mode(0o644))
            .map_err(|e| e.to_string())?;
        copy_file(
            &source_root.join("launch/narwhal3d.png"),
            &appdir.join("narwhal3d.png"),
            "AppImage icon",
        )?;
        std::os::unix::fs::symlink("narwhal3d.png", appdir.join(".DirIcon"))
            .map_err(|e| e.to_string())?;
        copy_file(
            &launcher,
            &app_root.join("narwhal3d.sh"),
            "Narwhal 3D launcher",
        )?;
        copy_tree(&package, &app_root.join("narwhal3d"), true)?;
        for name in LAUNCH_FILES {
            copy_file(
                &source_root.join("launch").join(name),
                &app_root.join("launch").join(name),
                &format!("launch asset {name}"),
            )?;
        }
        for name in PACKAGING_FILES {
            copy_file(
                &source_root.join("packaging").join(name),
                &app_root.join("packaging").join(name),
                &format!("packaging file {name}"),
            )?;
        }
        for name in ["LICENSE", "THIRD_PARTY_NOTICES"] {
            copy_file(
                &source_root.join(name),
                &app_root.join(name),
                &format!("project {name}"),
            )?;
        }
        copy_tree(&licenses, &app_root.join("licenses"), false)?;
        copy_tree(
            &runtime_libs_dir,
            &app_root.join(BUNDLED_LIB_RELATIVE),
            false,
        )?;
        let staged = stage_native_payload(
            &StageInputs {
                source_root: &source_root,
                app_root: &app_root,
                runtime_dir: &runtime_dir,
                native_dir: &native_dir,
                exact_save_dir: &exact_save_dir,
                pdf_dir: &pdf_dir,
                observed,
            },
            &pdf_record,
            &exact_save_record,
            host,
        )?;
        if let Some(observer) = staged {
            native_records.insert("document-observer".into(), observer);
        }
        validate_appdir_paths(&appdir)?;
        let marker = &locked.marker;
        let manifest = json!({
            "schema": 1,
            "identity": {
                "product": PRODUCT, "version": args.version, "platform": PLATFORM,
                "package_format": PACKAGE_FORMAT, "app_root": APP_ROOT_RELATIVE,
                "runtime_flavor": RUNTIME_FLAVOR, "blender_version": BLENDER_VERSION,
                "runtime_source_commit": BLENDER_SOURCE_COMMIT,
                "runtime_patch_aggregate_sha256": marker["patch_aggregate_sha256"],
                "runtime_binary_sha256": marker["binary_sha256"],
                "runtime_build_timestamp_utc": marker["build_timestamp_utc"],
                "runtime_build_source_date_epoch":
                    marker.get(RUNTIME_BUILD_EPOCH_KEY).cloned().unwrap_or(Value::Null),
                "appimagetool_version": APPIMAGETOOL_VERSION,
                "appimagetool_sha256": APPIMAGETOOL_SHA256,
                "appimage_runtime_version": APPIMAGE_RUNTIME_VERSION,
                "appimage_runtime_sha256": APPIMAGE_RUNTIME_SHA256,
                "source_revision": args.source_revision.to_lowercase(),
                "source_date_epoch": args.source_date_epoch,
                "max_host_glibc": format_glibc(MAX_HOST_GLIBC),
                "runtime_required_glibc": format_glibc(locked.glibc),
                "lock_sha256": locked.lock_sha,
            },
            "native_components": native_records,
            "exact_save_helper": exact_save_record,
            "runtime_libraries": runtime_libs_record,
            "pdf_renderer": pdf_record,
            "excluded_components": EXCLUDED_COMPONENTS,
            "inventory": inventory(&appdir)?,
        });
        let text = serde_json::to_string_pretty(&sorted(manifest)).unwrap() + "\n";
        fs::write(appdir.join(MANIFEST_RELATIVE), text).map_err(|e| e.to_string())?;
        validate_appdir_paths(&appdir)?;
        verify_bundle_self_contained(&app_root)?;
        normalize_mtimes(&appdir, args.source_date_epoch)?;
        invoke_appimagetool(
            &appimagetool,
            &appimage_runtime,
            &appdir,
            &appimage,
            &args.version,
            args.source_date_epoch,
        )?;
        fs::write(
            &checksum,
            format!(
                "{}  {}\n",
                sha256_file(&appimage)?,
                appimage.file_name().unwrap().to_string_lossy()
            ),
        )
        .map_err(|e| e.to_string())
    };
    if let Err(error) = build() {
        let _ = fs::remove_dir_all(&appdir);
        let _ = fs::remove_file(&appimage);
        let _ = fs::remove_file(&checksum);
        return Err(error);
    }
    Ok((appdir, appimage, checksum))
}

fn refuses<T>(result: R<T>, message: &str) -> R<()> {
    match result {
        Err(_) => Ok(()),
        Ok(_) => Err(message.into()),
    }
}

/// Pure local checks of the assembler contract (no inputs required).
pub fn self_check(host: &dyn Host) -> R<()> {
    for good in ["1.0.0", "2026.10-beta_1"] {
        if !safe_version(good)
            || !render_app_run(good)?.contains(&format!("export NARWHAL3D_VERSION={good}"))
        {
            return Err(format!("self-check did not render AppRun version: {good}"));
        }
    }
    for bad in ["", "../escape", "name/child", " space"] {
        if safe_version(bad) {
            return Err(format!("self-check accepted unsafe version: {bad:?}"));
        }
    }
    for preview in ["0.4.0", "0.4.12-alpha.1"] {
        validate_preview_version(preview)?;
    }
    for forbidden in ["0.3.9", "0.5.0", "1.0.0"] {
        refuses(
            validate_preview_version(forbidden),
            &format!("self-check accepted release outside 0.4.x: {forbidden}"),
        )?;
    }
    if LAUNCH_FILES.contains(&"build_brep_writer.sh") {
        return Err("self-check found exact-save helper in launch whitelist".into());
    }
    for included in ["cdr_reader.py", "cdr_writer.py"] {
        if is_excluded_package_payload(included) {
            return Err(format!(
                "self-check still excludes public CDR source: {included}"
            ));
        }
    }
    for excluded in [EXCLUDED_PACKAGE_FILES[0], "kernel/bin/helper"] {
        if !is_excluded_package_payload(excluded) {
            return Err(format!(
                "self-check accepted excluded package payload: {excluded}"
            ));
        }
    }
    if is_excluded_package_payload(EXCLUDED_PACKAGE_TREE) {
        return Err(
            "self-check rejected an empty kernel/bin directory rather than its payload".into(),
        );
    }
    let command = appimagetool_command(
        Path::new("appimagetool"),
        Path::new("runtime-x86_64"),
        Path::new("Narwhal.AppDir"),
        Path::new("Narwhal.AppImage"),
    );
    if command[2..4] != ["--runtime-file", "runtime-x86_64"] {
        return Err("self-check found appimagetool command without locked --runtime-file".into());
    }
    if validate_optional_epoch(&Value::Null, "self-check epoch")?.is_some()
        || validate_optional_epoch(&json!(0), "self-check epoch")? != Some(0)
    {
        return Err("self-check changed a valid native build epoch".into());
    }
    for invalid in [json!(-1), json!(true), json!("123")] {
        refuses(
            validate_optional_epoch(&invalid, "self-check epoch"),
            &format!("self-check accepted invalid native build epoch: {invalid}"),
        )?;
    }
    if !APP_RUN.contains("NARWHAL3D_APPIMAGE=1")
        || !APP_RUN.contains("usr/lib/narwhal3d/narwhal3d.sh")
    {
        return Err("self-check found an invalid AppRun launcher".into());
    }
    let desktop = render_desktop_entry("0.1.0")?;
    if !desktop.contains("Exec=AppRun %F") || !desktop.contains("Icon=narwhal3d") {
        return Err("self-check found an invalid AppImage desktop entry".into());
    }
    let scratch = Scratch::new(&std::env::temp_dir(), "narwhal3d-license-self-check-")?;
    let temporary = &scratch.0;
    let app_run = temporary.join("AppRun");
    fs::write(&app_run, APP_RUN).map_err(|e| e.to_string())?;
    run_checked(
        host,
        &[
            "sh".into(),
            "-n".into(),
            app_run.to_string_lossy().into_owned(),
        ],
        None,
        None,
        30,
    )
    .map_err(|e| format!("generated AppRun failed shell syntax validation: {e}"))?;
    let artifacts: BTreeMap<String, Value> = [(
        "appimage-runtime".to_string(),
        json!({"kind": "appimage-runtime", "version": APPIMAGE_RUNTIME_VERSION,
               "filename": "runtime-x86_64", "sha256": APPIMAGE_RUNTIME_SHA256}),
    )]
    .into();
    let wrong = temporary.join("runtime-x86_64");
    fs::write(&wrong, b"wrong runtime").map_err(|e| e.to_string())?;
    for candidate in [temporary.join("missing-runtime-x86_64"), wrong] {
        refuses(
            validate_appimage_runtime(&candidate, &artifacts),
            &format!(
                "self-check accepted missing/wrong AppImage runtime: {}",
                candidate.display()
            ),
        )?;
    }
    let licenses = temporary.join("licenses");
    fs::create_dir(&licenses).map_err(|e| e.to_string())?;
    fs::write(licenses.join("target.txt"), "license\n").map_err(|e| e.to_string())?;
    std::os::unix::fs::symlink("target.txt", licenses.join("linked.txt"))
        .map_err(|e| e.to_string())?;
    refuses(
        validate_source_tree(&licenses, "self-check licenses", true),
        "self-check accepted a symlink in the license directory",
    )?;
    let supervisor = temporary.join("supervisor-probe");
    fs::write(
        &supervisor,
        "#!/bin/sh\ncase \" $* \" in\n  *\" --memory-mib 64 \"*) printf '%s\\n' \
         '{\"returncode\":0,\"stdout\":\"\",\"stderr\":\"\",\"timed_out\":false,\"error\":null}' ;;\n  \
         *) exit 2 ;;\nesac\n",
    )
    .map_err(|e| e.to_string())?;
    fs::set_permissions(&supervisor, fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    probe_supervisor_memory(&supervisor, host)?;
    Ok(())
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> R<&'a str> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

const USAGE: &str = "usage: linux-release verify <AppDir|AppImage> --expected-version V --expected-source-revision R [--expected-source-date-epoch N] [--source-root DIR]
       linux-release assemble --version V --source-revision R --source-date-epoch N [--source-root DIR] --sdk-source stock --sdk-build DIR --runtime-dir DIR --native-components-dir DIR --pdf-renderer-dir DIR --document-core-artifacts DIR --exact-save-helper-dir DIR --runtime-libs-dir DIR --appimagetool FILE --appimage-runtime FILE --output-dir DIR
       linux-release self-check
       linux-release ui-core-probe <library>
       linux-release patch-provenance <source-root>";

const ASSEMBLE_FLAGS: [&str; 15] = [
    "--version",
    "--source-revision",
    "--source-date-epoch",
    "--source-root",
    "--sdk-source",
    "--sdk-build",
    "--runtime-dir",
    "--native-components-dir",
    "--pdf-renderer-dir",
    "--document-core-artifacts",
    "--exact-save-helper-dir",
    "--runtime-libs-dir",
    "--appimagetool",
    "--appimage-runtime",
    "--output-dir",
];

pub fn parse_assemble(rest: &[String]) -> R<AssembleArgs> {
    let mut map = BTreeMap::new();
    let mut i = 0;
    while i < rest.len() {
        let flag = rest[i].as_str();
        if !ASSEMBLE_FLAGS.contains(&flag) {
            return Err(format!("unknown argument: {flag}\n{USAGE}"));
        }
        map.insert(flag, value(rest, &mut i, flag)?.to_owned());
        i += 1;
    }
    let missing: Vec<&str> = ASSEMBLE_FLAGS
        .iter()
        .filter(|f| **f != "--source-root" && !map.contains_key(*f))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "required arguments missing: {}",
            missing.join(", ")
        ));
    }
    let path = |k: &str| PathBuf::from(&map[k]);
    Ok(AssembleArgs {
        version: map["--version"].clone(),
        source_revision: map["--source-revision"].clone(),
        source_date_epoch: map["--source-date-epoch"]
            .parse()
            .map_err(|_| "--source-date-epoch must be an integer")?,
        source_root: map
            .get("--source-root")
            .map(PathBuf::from)
            .unwrap_or_else(pure_gate::project_root),
        sdk_source: map["--sdk-source"].clone(),
        sdk_build: path("--sdk-build"),
        runtime_dir: path("--runtime-dir"),
        native_components_dir: path("--native-components-dir"),
        pdf_renderer_dir: path("--pdf-renderer-dir"),
        document_core_artifacts: path("--document-core-artifacts"),
        exact_save_helper_dir: path("--exact-save-helper-dir"),
        runtime_libs_dir: path("--runtime-libs-dir"),
        appimagetool: path("--appimagetool"),
        appimage_runtime: path("--appimage-runtime"),
        output_dir: path("--output-dir"),
    })
}

fn cli(args: &[String]) -> R<()> {
    let command = args.first().map(String::as_str).ok_or(USAGE)?;
    let rest = &args[1..];
    let host = RealHost;
    match command {
        "verify" => {
            let (mut release, mut version, mut revision, mut epoch) = (None, None, None, None);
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
                    "--expected-source-date-epoch" => {
                        let text = value(rest, &mut i, "--expected-source-date-epoch")?;
                        epoch = Some(text.parse::<u64>().map_err(|_| {
                            "--expected-source-date-epoch must be non-negative".to_string()
                        })?)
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
            let missing: Vec<&str> = [
                ("release", release.is_none()),
                ("--expected-version", version.is_none()),
                ("--expected-source-revision", revision.is_none()),
            ]
            .iter()
            .filter(|(_, m)| *m)
            .map(|(n, _)| *n)
            .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "required arguments missing: {}",
                    missing.join(", ")
                ));
            }
            let (release, version, revision) =
                (release.unwrap(), version.unwrap(), revision.unwrap());
            validate_preview_version(version)?;
            if !full_revision(revision) {
                return Err("--expected-source-revision must be a full 40-hex Git revision".into());
            }
            let resolved = resolve(&release);
            verify_release(
                &resolved,
                &Expected {
                    version,
                    revision,
                    source_date_epoch: epoch,
                    source_root: &source_root,
                },
                &host,
            )?;
            println!(
                "verified Narwhal 3D {version} Linux x86_64 release: {}",
                release.display()
            );
        }
        "assemble" => {
            let (appdir, appimage, checksum) = assemble(&parse_assemble(rest)?, &host)?;
            println!("appdir={}", appdir.display());
            println!("appimage={}", appimage.display());
            println!("checksum={}", checksum.display());
        }
        "self-check" => {
            crate::linux_release::self_check()?;
            self_check(&host)?;
            println!("linux-release self-check: OK");
        }
        "patch-provenance" => {
            let [root] = rest else {
                return Err(USAGE.into());
            };
            let (records, aggregate) = expected_patch_provenance(Path::new(root))?;
            println!(
                "{}",
                json!({"patch_inputs": records, "patch_aggregate_sha256": aggregate})
            );
        }
        "ui-core-probe" => {
            let [library] = rest else {
                return Err(USAGE.into());
            };
            println!("{}", host.ui_core_probe(Path::new(library), None)?);
        }
        "--help" | "-h" | "help" => println!("{USAGE}"),
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

/// Entry point for `narwhal-source-tools linux-release ...`; returns the exit code.
pub fn main(args: &[String]) -> i32 {
    match cli(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("linux-release: error: {e}");
            2
        }
    }
}
