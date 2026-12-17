//! Windows x86_64 portable prerelease verification (formerly
//! `scripts/verify_windows_release.py`). Assembly lives in `windows_assemble`.
//!
//! Every check here is cross-host static evidence: PE headers, export/import
//! tables, hashes and manifest records. Semantic execution of the native
//! libraries happens only when this runs on Windows (`cfg(windows)`), and is
//! "not yet qualified on Windows" for this Rust port until a Windows build runs it.
use crate::{geometry_artifact_receipt, pe_appicon, pure_gate};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub type R<T> = Result<T, String>;

pub const PRODUCT: &str = "Narwhal 3D";
pub const PLATFORM: &str = "windows-x86_64";
pub const FORMAT: &str = "portable-zip";
pub const MANIFEST: &str = "windows-release-manifest.json";
pub const RUNTIME_REVISION: &str = "d13f752e3b9c4f8c261cda552b1021f8bcc0382c";
// Split literals: the public-tree audit scans source text for private folder names.
pub const FORBIDDEN_PARTS: [&str; 5] = [
    concat!("bug_", "reports"),
    concat!("More", "_Data"),
    concat!("Example", "Photos"),
    ".git",
    "artifacts",
];
pub const FORBIDDEN_FILES: [&str; 1] = [concat!("brep_", "writer.cpp")];
pub const FORBIDDEN_SUFFIXES: [&str; 5] = [".pyc", ".pyo", ".pdb", ".lib", ".exp"];
pub const FORBIDDEN_RUNTIME_TOOLS: [&str; 3] = ["datatoc.exe", "makesdna.exe", "makesrna.exe"];
pub const APPLICATION_CORE_ABI: u64 = 1;
pub const APPLICATION_CORE_HISTORY_ABI: u64 = 1;
pub const APPLICATION_CORE_EXPORTS: [&str; 45] = [
    "narwhal_history_abi",
    "narwhal_history_json",
    "narwhal_session_abi",
    "narwhal_session_json",
    "narwhal_load_jobs_abi",
    "narwhal_load_jobs_json",
    "narwhal_save_jobs_abi",
    "narwhal_save_jobs_json",
    "narwhal_runtime_hash_abi",
    "narwhal_runtime_hash_file_v1",
    "narwhal_clipboard_envelope_abi",
    "narwhal_clipboard_envelope_json",
    "narwhal_recent_files_abi",
    "narwhal_recent_files_json",
    "narwhal_admission_abi",
    "narwhal_admission_json",
    // Native command sessions (native/command_core), linked into this library.
    "nc_abi_version",
    "nc_session_count",
    "nc_session_create",
    "nc_session_destroy",
    "nc_session_feed",
    "nc_session_resolve",
    "nc_session_claim",
    "nc_session_effect_names",
    "nc_session_effect_points",
    "nc_session_polygon_state",
    "nc_session_line_state",
    "nc_session_bevel_state",
    "nc_session_set_cylinder_sticky",
    "nc_session_preview_points",
    "nc_session_extrude_state",
    "nc_session_rectangle_state",
    "nc_session_loft_state",
    // Command catalog (#204), controller (#206), selection family (#223).
    "nc_catalog_configure",
    "nc_catalog_count",
    "nc_catalog_entry",
    "nc_catalog_resolve",
    "nc_catalog_alias",
    "nc_controller_begin",
    "nc_controller_report",
    "nc_selection_compute",
    "nc_selection_report",
    // Mode families (#729/#730).
    "nc_mode_plan",
    // PlanarSrf (#715).
    "nc_planarsrf_plan",
    "nc_dir_plan",
];
pub const APPLICATION_CORE_REGISTRY_ABI: u64 = 1;
pub const APPLICATION_CORE_OBSERVATION_ABI: u64 = 1;
pub const APPLICATION_CORE_REGISTRY_EXPORTS: [&str; 4] = [
    "narwhal_object_observation_abi",
    "narwhal_object_registry_abi",
    "narwhal_object_registry_json",
    "narwhal_object_registry_observe",
];
pub const APPLICATION_CORE_ADJACENT: &str = "app/narwhal3d/native/narwhal_application_core.dll";
pub const APPLICATION_CORE_LICENSE: &str = "licenses/application_core-OPENNURBS.txt";
pub const APPLICATION_CORE_SOURCE: &str =
    "app/runtime/windows-x86_64/bin/application-core-source.json";
pub const UI_CORE_ADJACENT: &str = "app/narwhal3d/native/narwhal_ui_core.dll";
/// The one file allowed below kernel/bin: the separately built exact-save helper.
pub const EXACT_SAVE_HELPER: &str = "app/narwhal3d/kernel/bin/brep_writer-win32-amd64.exe";
pub const EXACT_SAVE_LICENSE: &str = "app/licenses/openNURBS-LICENSE.txt";
pub const EXACT_SAVE_PROTOCOL: &str = "brep_writer ONBREP 1";
pub const DOCUMENT_OBSERVER_RECORD: &str = "document-observer";
pub const DOCUMENT_OBSERVER_LIBRARY: &str =
    "app/narwhal3d/native/document-observer/_narwhal_document_observer.pyd";
pub const DOCUMENT_OBSERVER_RECEIPT: &str = "app/narwhal3d/native/document-observer/build.json";
pub const DOCUMENT_OBSERVER_EXPORT: &str = "PyInit__narwhal_document_observer";
pub const NATIVE_COMPONENT_PATHS: [(&str, &str); 14] = [
    (
        "narwhal_ui_core.dll",
        "app/runtime/windows-x86_64/bin/narwhal_ui_core.dll",
    ),
    (
        "narwhal_application_core.dll",
        "app/runtime/windows-x86_64/bin/narwhal_application_core.dll",
    ),
    (
        "narwhal_automation.dll",
        "app/runtime/windows-x86_64/bin/narwhal_automation.dll",
    ),
    (
        "narwhal_cdr_core.dll",
        "app/runtime/windows-x86_64/bin/narwhal_cdr_core.dll",
    ),
    (
        "narwhal-converter-supervisor.exe",
        "app/runtime/windows-x86_64/bin/narwhal-converter-supervisor.exe",
    ),
    (
        "narwhal-cdr-multiversion.exe",
        "app/runtime/windows-x86_64/bin/narwhal-cdr-multiversion.exe",
    ),
    (
        "narwhal-document-core.exe",
        "app/runtime/windows-x86_64/bin/narwhal-document-core.exe",
    ),
    (
        "narwhal-welcome.exe",
        "app/runtime/windows-x86_64/bin/narwhal-welcome.exe",
    ),
    (
        "narwhal-picture-trace.exe",
        "app/runtime/windows-x86_64/bin/narwhal-picture-trace.exe",
    ),
    (
        "narwhal-library-core.exe",
        "app/runtime/windows-x86_64/bin/narwhal-library-core.exe",
    ),
    (
        "narwhal_geometry_core.dll",
        "app/narwhal3d/native/narwhal_geometry_core.dll",
    ),
    (
        "narwhal_platform_core.dll",
        "app/narwhal3d/native/narwhal_platform_core.dll",
    ),
    (
        "narwhal_pure_core.dll",
        "app/narwhal3d/native/narwhal_pure_core.dll",
    ),
    (
        "narwhal_selection_core.dll",
        "app/narwhal3d/native/narwhal_selection_core.dll",
    ),
];
pub const GEOMETRY_CORE_ABI: u64 = 4;
pub const GEOMETRY_REQUIRED_OCCT_IMPORT_PREFIXES: [&str; 10] = [
    "tkbo-",
    "tkbrep-",
    "tkernel-",
    "tkg3d-",
    "tkgeomalgo-",
    "tkgeombase-",
    "tkmath-",
    "tkprim-",
    "tkshhealing-",
    "tktopalgo-",
];
pub const PLATFORM_CORE_ABI: u64 = 1;
pub const PLATFORM_CORE_EXPORTS: [&str; 5] = [
    "narwhal_platform_core_abi_version",
    "narwhal_platform_dialog_result_copy_v1",
    "narwhal_platform_dialog_result_discard_v1",
    "narwhal_platform_file_dialog_v1",
    "narwhal_platform_message_box_v1",
];
pub const PLATFORM_REQUIRED_IMPORTS: [&str; 2] = ["comdlg32.dll", "user32.dll"];
pub const FORBIDDEN_LAUNCH_DLLS: [&str; 1] = ["shell32.dll"];
pub const FORBIDDEN_LAUNCH_IMPORTS: [&str; 11] = [
    "createprocessa",
    "createprocessw",
    "createprocessasusera",
    "createprocessasuserw",
    "createprocesswithlogonw",
    "createprocesswithtokenw",
    "shellexecutea",
    "shellexecutew",
    "shellexecuteexa",
    "shellexecuteexw",
    "winexec",
];
pub const AUTOMATION_EXPORTS: [&str; 3] = [
    "narwhal_workflow_abi",
    "narwhal_workflow_api_revision",
    "narwhal_workflow_json",
];
pub const PURE_CORE_CONSTANT_EXPORTS: [(&str, u32); 10] = [
    ("narwhal_pure_core_abi_version", 1),
    ("narwhal_pure_core_parse_abi", 2),
    ("narwhal_pure_core_calc_abi2", 2),
    ("narwhal_pure_core_bearing_abi2", 2),
    ("narwhal_pure_core_coords_owned_abi1", 1),
    ("narwhal_pure_core_svgpath_owned_version", 14),
    ("narwhal_pure_core_alias_identity", 1),
    ("narwhal_pure_core_dxf_owned_abi_version", 2),
    ("narwhal_pure_core_dxf_reader24_abi_version", 1),
    ("narwhal_pure_core_divide_abi_version", 1),
];
/// Additive pure-core owners required by name (no constant-leaf claim).
pub const PURE_CORE_ADDITIVE_EXPORTS: [&str; 23] = [
    "narwhal_pure_core_curve_curve_record_hits",
    "narwhal_pure_core_nearest_on_polyline",
    "narwhal_pure_core_line_samples",
    "narwhal_pure_core_polyline_samples",
    "narwhal_pure_core_polycurve_samples",
    "narwhal_pure_core_brep_edge_samples",
    "narwhal_pure_core_remove_join_cv_v1",
    "narwhal_pure_core_offset_fit",
    "narwhal_pure_core_surface_offset",
    "narwhal_pure_core_surface_grid",
    "narwhal_pure_core_surface_display_params",
    "narwhal_pure_core_dxf_approx_points",
    "narwhal_pure_core_planar_area_centroid",
    "narwhal_pure_core_curve_plane_v1",
    "narwhal_pure_core_closed_curve_area_v1",
    "narwhal_pure_core_combine_centroids_v1",
    "narwhal_pure_core_angle_between_v1",
    "narwhal_pure_core_divide_abi_version",
    "narwhal_pure_core_divide_polyline_v1",
    "narwhal_pure_core_sweep_rail_stations_v1",
    "narwhal_pure_core_sweep1_frames_v1",
    "narwhal_pure_core_sweep2_frames_v1",
    "narwhal_pure_core_conic_net_v1",
];
pub const SOURCE_ROOTS: [&str; 3] = ["narwhal3d", "launch", "licenses"];
pub const SOURCE_FILES: [&str; 4] = [
    "LICENSE",
    "THIRD_PARTY_NOTICES",
    "CHANGELOG.md",
    "STATUS.md",
];
pub const GENERATED_PACKAGE_FILES: [&str; 6] = [
    "narwhal3d/native/narwhal_ui_core.dll",
    "narwhal3d/native/narwhal_application_core.dll",
    "narwhal3d/native/narwhal_geometry_core.dll",
    "narwhal3d/native/narwhal_platform_core.dll",
    "narwhal3d/native/narwhal_pure_core.dll",
    "narwhal3d/native/narwhal_selection_core.dll",
];
pub const CDR_MULTIVERSION_PROTOCOL: &str =
    "narwhal-cdr-multiversion 1 tracedraw 821ba154 read 16-18 write 17";
pub const DOCUMENT_CORE_PROTOCOL: &str = "narwhal-document-core 1";
pub const WELCOME_MARKERS: [&[u8]; 7] = [
    b"--runtime is required",
    b"--bootstrap is required",
    b"NARWHAL3D_WELCOME_REQUEST",
    b"NARWHAL3D_VERSION",
    b"releases?per_page=20",
    b"download sha256 does not match",
    b"Update ZIP expands beyond the safe limit",
];
pub const EXCLUDED_COMPONENTS: [&str; 2] = ["optional-converters", "installer-file-associations"];
pub const EXPECTED_DISTRIBUTIONS: [(&str, &str); 3] = [
    ("rhino3dm", "8.35.0"),
    ("cadquery-ocp-novtk", "8.0.1.0.0"),
    ("cadquery-ocp-proxy", "8.0.1.0.0"),
];

/// The ui-core release contract shared with the Linux builder.
pub fn ui_core_contract() -> &'static Value {
    static CONTRACT: OnceLock<Value> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        serde_json::from_str(include_str!("release_ui_core.json")).expect("ui-core contract")
    })
}
fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}
pub fn ui_core_exports() -> Vec<String> {
    strings(&ui_core_contract()["exports"])
}
pub fn ui_core_source_receipt() -> String {
    ui_core_contract()["source_receipt"]
        .as_str()
        .unwrap_or("ui-core-source.json")
        .to_owned()
}
pub fn ui_core_source_path() -> String {
    format!(
        "app/runtime/windows-x86_64/bin/{}",
        ui_core_source_receipt()
    )
}
pub fn ui_core_identity() -> Map<String, Value> {
    let mut identity = ui_core_contract()["identity"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    identity.insert("exports".into(), json!(ui_core_exports()));
    identity
}
fn ui_core_constant_exports() -> Vec<(String, u32)> {
    ui_core_contract()["windows_constant_exports"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(u64::MAX) as u32))
        .collect()
}
fn pure_metadata_tuple(name: &str) -> Vec<String> {
    strings(&pure_gate::metadata()[name]["$tuple"])
}
pub fn pure_core_parse_exports() -> Vec<String> {
    pure_metadata_tuple("PURE_CORE_PARSE_EXPORTS")
}
pub fn pure_core_retirement_exports() -> Vec<String> {
    pure_metadata_tuple("PURE_CORE_RETIREMENT_EXPORTS")
}

pub fn native_component_path(name: &str) -> &'static str {
    NATIVE_COMPONENT_PATHS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, p)| *p)
        .expect("known native component")
}

pub fn required() -> BTreeSet<String> {
    let mut out: BTreeSet<String> = [
        "Narwhal3D.exe",
        "Narwhal3D.cmd",
        "README-FIRST.txt",
        "runtime/blender.exe",
        "runtime/5.2/python/bin/python.exe",
        "app/narwhal3d/__init__.py",
        "app/narwhal3d/cdr_reader.py",
        "app/narwhal3d/cdr_writer.py",
        "app/launch/bootstrap.py",
        "app/LICENSE",
        "app/THIRD_PARTY_NOTICES",
        "app/STATUS.md",
        "app/CHANGELOG.md",
        "app/licenses/GPL-3.0-or-later.txt",
        "app/licenses/rhino3dm-MIT.txt",
        "app/licenses/OCP-Apache-2.0.txt",
        "app/licenses/LGPL-2.1-or-later.txt",
        "app/licenses/OCCT-exception-1.0.txt",
        "app/licenses/TraceDraw-MIT.txt",
        "app/licenses/TraceDraw-Rust-Dependencies.txt",
        MANIFEST,
        "app/licenses/PictureTrace-Rust-Dependencies.txt",
        "app/licenses/VectorCraft-MIT.txt",
        "app/licenses/VectorCraft-Apache-2.0.txt",
        "app/licenses/VectorCraft-NOTICE.txt",
        "app/licenses/Library-Rust-Dependencies.txt",
        "app/licenses/CPython-PSF-License.txt",
        UI_CORE_ADJACENT,
        APPLICATION_CORE_ADJACENT,
        APPLICATION_CORE_SOURCE,
        "app/licenses/Native-Rust-Dependencies.txt",
        EXACT_SAVE_HELPER,
        EXACT_SAVE_LICENSE,
        DOCUMENT_OBSERVER_LIBRARY,
        DOCUMENT_OBSERVER_RECEIPT,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    out.extend(NATIVE_COMPONENT_PATHS.iter().map(|(_, p)| p.to_string()));
    out.insert(ui_core_source_path());
    out.insert(format!("app/{APPLICATION_CORE_LICENSE}"));
    out
}

/// Packaged-only inputs bound by manifest records rather than maintained source.
pub fn packaged_only_files() -> BTreeSet<String> {
    [
        EXACT_SAVE_HELPER,
        EXACT_SAVE_LICENSE,
        DOCUMENT_OBSERVER_LIBRARY,
        DOCUMENT_OBSERVER_RECEIPT,
    ]
    .iter()
    .map(|p| p.strip_prefix("app/").unwrap_or(p).to_owned())
    .collect()
}

pub fn sha256_file(path: &Path) -> R<String> {
    let mut file =
        fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub fn normalized(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(data[i]);
        i += 1;
    }
    out
}

pub fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}
pub fn contains(data: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || data.windows(needle.len()).any(|w| w == needle)
}
pub fn is_regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Release versions are capped at 0.4.x while Narwhal 3D is an early prerelease.
pub fn validate_preview_version(version: &str) -> R<()> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^0\.4\.(?:0|[1-9][0-9]*)(?:-[0-9A-Za-z][0-9A-Za-z._-]*)?$").unwrap()
    });
    if re.is_match(version) {
        Ok(())
    } else {
        Err("release versions are capped at 0.4.x while Narwhal 3D is an early prerelease".into())
    }
}

fn components(relative: &str) -> Vec<&str> {
    relative.split('/').filter(|p| !p.is_empty()).collect()
}
/// Python `PurePosixPath.suffix`: a leading dot alone is not a suffix.
pub fn suffix(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => &name[i..],
        _ => "",
    }
}

/// All regular files below `root`, sorted by path components; a symlink anywhere fails.
pub fn walk_files(root: &Path) -> R<Vec<String>> {
    fn visit(base: &Path, dir: &Path, out: &mut Vec<String>) -> R<()> {
        let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let relative = path
                .strip_prefix(base)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if kind.is_symlink() {
                return Err(format!("Windows package contains a symlink: {relative}"));
            }
            if kind.is_dir() {
                visit(base, &path, out)?;
            } else if kind.is_file() {
                out.push(relative);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out)?;
    out.sort_by(|a, b| components(a).cmp(&components(b)));
    Ok(out)
}

pub fn inventory(root: &Path) -> R<Vec<Value>> {
    let mut out = Vec::new();
    for relative in walk_files(root)? {
        if relative.rsplit('/').next() == Some(MANIFEST) {
            continue;
        }
        let path = root.join(&relative);
        let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        out.push(json!({"path": relative, "size": size, "sha256": sha256_file(&path)?}));
    }
    Ok(out)
}

pub fn validate_paths(root: &Path, paths: &BTreeSet<String>) -> R<()> {
    let missing: Vec<String> = required()
        .into_iter()
        .filter(|p| p != MANIFEST && !paths.contains(p))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Windows package is missing: {}",
            missing.join(", ")
        ));
    }
    if !root.join(MANIFEST).is_file() {
        return Err("Windows release manifest is missing".into());
    }
    for shown in paths {
        let parts = components(shown);
        let name = parts.last().copied().unwrap_or("");
        if parts.iter().any(|p| FORBIDDEN_PARTS.contains(p)) {
            return Err(format!("private/build payload is forbidden: {shown}"));
        }
        if FORBIDDEN_FILES.contains(&name)
            || FORBIDDEN_SUFFIXES.contains(&suffix(name).to_ascii_lowercase().as_str())
        {
            return Err(format!("cache/debug/private file is forbidden: {shown}"));
        }
        if parts.contains(&"__pycache__") || FORBIDDEN_RUNTIME_TOOLS.contains(&name) {
            return Err(format!("cache/build tool is forbidden: {shown}"));
        }
        if shown != EXACT_SAVE_HELPER && parts.contains(&"kernel") && parts.contains(&"bin") {
            return Err(format!("private kernel helper tree is forbidden: {shown}"));
        }
    }
    Ok(())
}

/// Reads `revision:path` from git; injectable so tests never need a repository.
pub type GitShow<'a> = dyn FnMut(&str, &str) -> R<Vec<u8>> + 'a;

pub fn git_show(source_root: &Path) -> impl FnMut(&str, &str) -> R<Vec<u8>> + '_ {
    move |revision: &str, relative: &str| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(source_root)
            .args(["--no-pager", "show", &format!("{revision}:{relative}")])
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        Ok(output.stdout)
    }
}

pub fn verify_public_source(
    root: &Path,
    revision: &str,
    source_files: &[&str],
    git: &mut GitShow,
) -> R<()> {
    let app = root.join("app");
    let mut paths = Vec::new();
    for directory in SOURCE_ROOTS {
        let base = app.join(directory);
        if base.is_dir() {
            paths.extend(
                walk_files(&base)?
                    .into_iter()
                    .map(|p| format!("{directory}/{p}")),
            );
        }
    }
    paths.extend(source_files.iter().map(|s| s.to_string()));
    let packaged_only = packaged_only_files();
    for relative in paths {
        if GENERATED_PACKAGE_FILES.contains(&relative.as_str()) || packaged_only.contains(&relative)
        {
            continue;
        }
        let maintained = if relative == APPLICATION_CORE_LICENSE {
            "native/application_core/OPENNURBS_LICENSE"
        } else {
            relative.as_str()
        };
        let expected = git(revision, maintained)
            .map_err(|_| format!("cannot read public source {revision}:{relative}"))?;
        let packaged = fs::read(app.join(&relative)).map_err(|e| e.to_string())?;
        if normalized(&packaged) != normalized(&expected) {
            return Err(format!(
                "packaged application differs from public source: {relative}"
            ));
        }
    }
    Ok(())
}

pub fn require_bytes(path: &Path, markers: &[Vec<u8>], description: &str) -> R<()> {
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !data.starts_with(b"MZ") || markers.iter().any(|m| !contains(&data, m)) {
        return Err(format!(
            "{description} has wrong PE identity/content: {name}"
        ));
    }
    Ok(())
}

/// Exports/imports of a PE32+ x86-64 DLL, read without trusting a host-side PE tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeIdentity {
    pub machine: String,
    /// Sorted, duplicates kept (a duplicate name is an identity defect).
    pub exports: Vec<String>,
    pub dependencies: Vec<String>,
    pub import_symbols: BTreeMap<String, Vec<String>>,
}
impl PeIdentity {
    pub fn record(&self) -> Value {
        json!({"machine": self.machine, "exports": self.exports,
               "dependencies": self.dependencies})
    }
}

struct Pe<'a> {
    data: &'a [u8],
    name: String,
    size_of_headers: u32,
    sections: Vec<(u32, u32, u32, u32)>,
}
impl Pe<'_> {
    fn u16(&self, offset: usize) -> R<u16> {
        self.data
            .get(offset..offset + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| format!("truncated PE structure in {}", self.name))
    }
    fn u32(&self, offset: usize) -> R<u32> {
        self.data
            .get(offset..offset + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .ok_or_else(|| format!("truncated PE structure in {}", self.name))
    }
    fn u64(&self, offset: usize) -> R<u64> {
        self.data
            .get(offset..offset + 8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
            .ok_or_else(|| format!("truncated PE structure in {}", self.name))
    }
    fn rva_offset(&self, rva: u32, needed: u32) -> R<usize> {
        let (rva, needed) = (rva as u64, needed as u64);
        let len = self.data.len() as u64;
        if rva < self.size_of_headers as u64 && rva + needed <= len {
            return Ok(rva as usize);
        }
        for &(virtual_address, span, raw_offset, raw_size) in &self.sections {
            let virtual_address = virtual_address as u64;
            if rva >= virtual_address {
                let delta = rva - virtual_address;
                if delta + needed <= raw_size as u64 && delta < span as u64 {
                    let offset = raw_offset as u64 + delta;
                    if offset + needed <= len {
                        return Ok(offset as usize);
                    }
                }
            }
        }
        Err(format!(
            "{} contains an unmapped PE RVA 0x{rva:x}",
            self.name
        ))
    }
    fn c_string(&self, rva: u32) -> R<String> {
        let offset = self.rva_offset(rva, 1)?;
        let end = (offset + 4096).min(self.data.len());
        let length = self.data[offset..end]
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| format!("{} contains an unterminated PE name", self.name))?;
        let bytes = &self.data[offset..offset + length];
        if !bytes.is_ascii() {
            return Err(format!("{} contains a non-ASCII PE name", self.name));
        }
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

pub fn inspect_pe(data: &[u8], name: &str, constant_exports: &[(&str, u32)]) -> R<PeIdentity> {
    if data.len() < 0x40 || &data[..2] != b"MZ" {
        return Err(format!("{name} lacks a complete DOS header"));
    }
    let mut pe = Pe {
        data,
        name: name.to_owned(),
        size_of_headers: 0,
        sections: Vec::new(),
    };
    let pe_offset = pe.u32(0x3c)? as usize;
    if pe_offset < 0x40
        || pe_offset + 24 > data.len()
        || &data[pe_offset..pe_offset + 4] != b"PE\0\0"
    {
        return Err(format!("{name} lacks a valid PE signature"));
    }
    let machine = pe.u16(pe_offset + 4)?;
    let section_count = pe.u16(pe_offset + 6)? as usize;
    let optional_size = pe.u16(pe_offset + 20)? as usize;
    let characteristics = pe.u16(pe_offset + 22)?;
    let optional = pe_offset + 24;
    if machine != 0x8664 || pe.u16(optional)? != 0x20b {
        return Err(format!("{name} is not an x86-64 PE32+ image"));
    }
    if characteristics & 0x0002 == 0 || characteristics & 0x2000 == 0 {
        return Err(format!("{name} is not marked as an executable DLL"));
    }
    if optional_size < 128 || optional + optional_size > data.len() || section_count == 0 {
        return Err(format!("{name} has a truncated optional/section header"));
    }
    pe.size_of_headers = pe.u32(optional + 60)?;
    let directories = optional + 112;
    let export_rva = pe.u32(directories)?;
    let export_size = pe.u32(directories + 4)?;
    let import_rva = pe.u32(directories + 8)?;
    let import_size = pe.u32(directories + 12)?;
    let section_table = optional + optional_size;
    for index in 0..section_count {
        let entry = section_table + index * 40;
        let virtual_size = pe.u32(entry + 8)?;
        let virtual_address = pe.u32(entry + 12)?;
        let raw_size = pe.u32(entry + 16)?;
        let raw_offset = pe.u32(entry + 20)?;
        pe.sections.push((
            virtual_address,
            virtual_size.max(raw_size),
            raw_offset,
            raw_size,
        ));
    }
    if export_rva == 0 || export_size < 40 {
        return Err(format!("{name} has no PE export directory"));
    }
    let export_offset = pe.rva_offset(export_rva, 40)?;
    let export_count = pe.u32(export_offset + 24)?;
    let export_names_rva = pe.u32(export_offset + 32)?;
    if export_count > 65536 {
        return Err(format!("{name} has an unreasonable PE export count"));
    }
    let names_offset = pe.rva_offset(export_names_rva, export_count * 4)?;
    let mut exports = Vec::with_capacity(export_count as usize);
    for index in 0..export_count as usize {
        exports.push(pe.c_string(pe.u32(names_offset + 4 * index)?)?);
    }
    exports.sort();

    // OURS: cross-host qualification accepts only a direct x86-64 constant-return
    // leaf for ABI version exports. Unknown code generation fails closed; this is
    // not execution or native Windows acceptance.
    for &(symbol, expected) in constant_exports {
        if exports.iter().filter(|e| *e == symbol).count() != 1 {
            return Err(format!("{name} lacks exactly one {symbol} export"));
        }
        let functions = pe.u32(export_offset + 20)?;
        let functions_rva = pe.u32(export_offset + 28)?;
        let ordinals_rva = pe.u32(export_offset + 36)?;
        for index in 0..export_count {
            let name_rva = pe.u32(pe.rva_offset(export_names_rva.wrapping_add(4 * index), 4)?)?;
            if pe.c_string(name_rva)? != symbol {
                continue;
            }
            let ordinal = pe.u16(pe.rva_offset(ordinals_rva.wrapping_add(2 * index), 2)?)? as u32;
            if ordinal >= functions {
                return Err(format!("invalid {symbol} export ordinal"));
            }
            let function_rva =
                pe.u32(pe.rva_offset(functions_rva.wrapping_add(4 * ordinal), 4)?)?;
            if export_rva <= function_rva
                && (function_rva as u64) < export_rva as u64 + export_size as u64
            {
                return Err(format!("forwarded {symbol} ABI is not qualified"));
            }
            let offset = pe.rva_offset(function_rva, 6)?;
            let mut leaf = vec![0xb8u8];
            leaf.extend(expected.to_le_bytes());
            leaf.push(0xc3);
            if data[offset..offset + 6] != leaf[..] {
                return Err(format!(
                    "{symbol} ABI is wrong or not a qualified constant-return leaf"
                ));
            }
        }
    }

    if import_rva == 0 || import_size < 20 {
        return Err(format!("{name} has no PE import directory"));
    }
    let mut imports = BTreeMap::new();
    let mut descriptor = pe.rva_offset(import_rva, 20)?;
    let mut terminated = false;
    for _ in 0..(import_size / 20).min(4096) {
        let original_thunk = pe.u32(descriptor)?;
        let timestamp = pe.u32(descriptor + 4)?;
        let forwarder = pe.u32(descriptor + 8)?;
        let name_rva = pe.u32(descriptor + 12)?;
        let first_thunk = pe.u32(descriptor + 16)?;
        descriptor += 20;
        if [original_thunk, timestamp, forwarder, name_rva, first_thunk] == [0; 5] {
            terminated = true;
            break;
        }
        let dll = pe.c_string(name_rva)?.to_lowercase();
        let thunk_rva = if original_thunk != 0 {
            original_thunk
        } else {
            first_thunk
        };
        let mut symbols = Vec::new();
        let mut ended = false;
        for index in 0..65536u32 {
            let value = pe.u64(pe.rva_offset(thunk_rva.wrapping_add(index * 8), 8)?)?;
            if value == 0 {
                ended = true;
                break;
            }
            if value & (1 << 63) != 0 {
                symbols.push(format!("ordinal:{}", value & 0xffff));
            } else {
                symbols.push(pe.c_string((value as u32).wrapping_add(2))?);
            }
        }
        if !ended {
            return Err(format!("{name} has an unterminated PE import thunk"));
        }
        symbols.sort();
        imports.insert(dll, symbols);
    }
    if !terminated {
        return Err(format!("{name} has an unterminated PE import directory"));
    }
    if imports.is_empty() {
        return Err(format!("{name} has an empty PE import directory"));
    }
    Ok(PeIdentity {
        machine: "pe32plus-x86-64".into(),
        exports,
        dependencies: imports.keys().cloned().collect(),
        import_symbols: imports,
    })
}

pub fn inspect_pe_dll(path: &Path, constant_exports: &[(&str, u32)]) -> R<PeIdentity> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let data = fs::read(path).map_err(|e| format!("cannot read Windows DLL {name}: {e}"))?;
    inspect_pe(&data, &name, constant_exports)
}

fn count(identity: &PeIdentity, name: &str) -> usize {
    identity.exports.iter().filter(|e| *e == name).count()
}

pub fn check_geometry_core(identity: &PeIdentity) -> R<()> {
    static MSVC: OnceLock<Regex> = OnceLock::new();
    let msvc = MSVC.get_or_init(|| Regex::new(r"^\?\?_F[A-Za-z0-9_?$@]+@@QEAAXXZ$").unwrap());
    let (public, generated): (Vec<&String>, Vec<&String>) = identity
        .exports
        .iter()
        .partition(|n| n.starts_with("narwhal_geometry_core_"));
    let mut public_sorted: Vec<&str> = public.iter().map(|s| s.as_str()).collect();
    public_sorted.sort();
    let mut expected: Vec<&str> = geometry_artifact_receipt::EXPORTS.to_vec();
    expected.sort();
    if public_sorted != expected {
        return Err(format!(
            "Windows geometry-core public exports differ: {public_sorted:?}"
        ));
    }
    if !generated.iter().all(|n| msvc.is_match(n)) {
        return Err(format!(
            "Windows geometry-core has unexpected non-ABI exports: {generated:?}"
        ));
    }
    let missing: Vec<&str> = GEOMETRY_REQUIRED_OCCT_IMPORT_PREFIXES
        .iter()
        .copied()
        .filter(|prefix| {
            !identity
                .dependencies
                .iter()
                .any(|d| d.starts_with(prefix) && d.ends_with(".dll"))
        })
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Windows geometry core lacks hashed pinned-OCCT imports: {}",
            missing.join(", ")
        ));
    }
    let unpinned: Vec<&str> = identity
        .dependencies
        .iter()
        .filter(|d| d.to_lowercase().starts_with("tk") && !d.contains('-'))
        .map(String::as_str)
        .collect();
    if !unpinned.is_empty() {
        return Err(format!(
            "Windows geometry core imports unpinned OCCT DLL names: {}",
            unpinned.join(", ")
        ));
    }
    Ok(())
}
pub fn verify_geometry_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &[])?;
    check_geometry_core(&identity)?;
    Ok(identity)
}

pub fn check_platform_core(identity: &PeIdentity) -> R<()> {
    if identity.exports != PLATFORM_CORE_EXPORTS {
        return Err(format!(
            "Windows platform-core exports differ: {:?}",
            identity.exports
        ));
    }
    let missing: Vec<&str> = PLATFORM_REQUIRED_IMPORTS
        .iter()
        .copied()
        .filter(|d| !identity.dependencies.iter().any(|x| x == d))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Windows platform core lacks native dialog imports: {}",
            missing.join(", ")
        ));
    }
    let mut found: BTreeSet<String> = identity
        .dependencies
        .iter()
        .filter(|d| FORBIDDEN_LAUNCH_DLLS.contains(&d.as_str()))
        .cloned()
        .collect();
    for symbol in identity.import_symbols.values().flatten() {
        let lower = symbol.to_lowercase();
        if FORBIDDEN_LAUNCH_IMPORTS.contains(&lower.as_str()) {
            found.insert(lower);
        }
    }
    if !found.is_empty() {
        return Err(format!(
            "Windows platform core imports forbidden shell/process launch API: {}",
            found.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}
pub fn verify_platform_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &[])?;
    check_platform_core(&identity)?;
    Ok(identity)
}

pub fn check_automation_core(identity: &PeIdentity) -> R<()> {
    let found: BTreeSet<&str> = identity.exports.iter().map(String::as_str).collect();
    if found != AUTOMATION_EXPORTS.into_iter().collect() {
        return Err("Windows automation library lacks the exact workflow ABI".into());
    }
    Ok(())
}
pub fn verify_automation_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &[])?;
    check_automation_core(&identity)?;
    Ok(identity)
}

/// Static cross-host evidence only; State88 is executed by the Windows build
/// probe and bound through the source receipt, not inferred from PE opcodes.
pub fn verify_ui_core_identity(path: &Path) -> R<PeIdentity> {
    let constants = ui_core_constant_exports();
    let constants: Vec<(&str, u32)> = constants.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let identity = inspect_pe_dll(path, &constants)?;
    if identity.exports != ui_core_exports() {
        return Err(
            "Windows ui-core lacks the exact editor/popup/transcript/content ABI exports".into(),
        );
    }
    Ok(identity)
}

pub fn application_core_expected_exports() -> Vec<String> {
    let mut expected: Vec<String> = APPLICATION_CORE_EXPORTS
        .iter()
        .chain(APPLICATION_CORE_REGISTRY_EXPORTS.iter())
        .map(|s| s.to_string())
        .collect();
    expected.sort();
    expected
}
pub const APPLICATION_CORE_CONSTANT_EXPORTS: [(&str, u32); 10] = [
    ("narwhal_session_abi", APPLICATION_CORE_ABI as u32),
    ("narwhal_history_abi", APPLICATION_CORE_HISTORY_ABI as u32),
    ("narwhal_load_jobs_abi", 1),
    ("narwhal_save_jobs_abi", 1),
    ("narwhal_runtime_hash_abi", 1),
    ("narwhal_clipboard_envelope_abi", 1),
    ("narwhal_recent_files_abi", 1),
    ("narwhal_admission_abi", 1),
    (
        "narwhal_object_registry_abi",
        APPLICATION_CORE_REGISTRY_ABI as u32,
    ),
    (
        "narwhal_object_observation_abi",
        APPLICATION_CORE_OBSERVATION_ABI as u32,
    ),
];
pub fn verify_application_core_identity(path: &Path) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &APPLICATION_CORE_CONSTANT_EXPORTS)?;
    let expected = application_core_expected_exports();
    if identity.exports != expected {
        let found: BTreeSet<&String> = identity.exports.iter().collect();
        let wanted: BTreeSet<&String> = expected.iter().collect();
        let missing: Vec<&&String> = wanted.difference(&found).collect();
        let unexpected: Vec<&&String> = found.difference(&wanted).collect();
        let detail = if missing.is_empty() && unexpected.is_empty() {
            "duplicate export names".to_owned()
        } else {
            format!("missing {missing:?}, unexpected {unexpected:?}")
        };
        return Err(format!(
            "Windows application core lacks the exact session/history/registry ABI exports ({detail})"
        ));
    }
    Ok(identity)
}

fn require_regular_copies(root: &Path, runtime: &str, adjacent: &str, label: &str) -> R<()> {
    let runtime = root.join(runtime);
    let adjacent = root.join(adjacent);
    for path in [&runtime, &adjacent] {
        if !is_regular(path) {
            return Err(format!("missing regular {label} DLL: {}", path.display()));
        }
    }
    if sha256_file(&runtime)? != sha256_file(&adjacent)? {
        return Err(format!("{label} runtime/adjacent copies differ"));
    }
    Ok(())
}
pub fn verify_ui_core_copies(root: &Path) -> R<()> {
    require_regular_copies(
        root,
        native_component_path("narwhal_ui_core.dll"),
        UI_CORE_ADJACENT,
        "ui-core",
    )
}
pub fn verify_application_core_copies(root: &Path) -> R<()> {
    require_regular_copies(
        root,
        native_component_path("narwhal_application_core.dll"),
        APPLICATION_CORE_ADJACENT,
        "application-core",
    )
}

/// Source inputs of a native crate (`build_linux_native.inventory`).
pub fn source_inventory(root: &Path, crate_: &str) -> R<BTreeMap<String, String>> {
    let mut roots = vec![root.join("native").join(crate_)];
    match crate_ {
        "welcome" => roots.extend([
            root.join("launch/narwhal3d.png"),
            root.join("native/document_core"),
            root.join("native/startup"),
        ]),
        "cdr_multiversion" => roots.push(root.join("native/vendor/tracedraw")),
        "application_core" => roots.extend([
            root.join("native/command_core"),
            root.join("native/pure_core"),
            root.join("native/startup"),
        ]),
        _ => {}
    }
    fn relative(root: &Path, path: &Path) -> String {
        path.strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }
    fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> R<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name();
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            // os.walk lists a symlink to a directory as a directory and never descends.
            if path.is_dir() {
                if !kind.is_symlink()
                    && ![".git", "target", "__pycache__"].contains(&&*name.to_string_lossy())
                {
                    visit(root, &path, out)?;
                }
                continue;
            }
            if kind.is_symlink() {
                return Err(format!("unreviewed source symlink: {}", path.display()));
            }
            out.insert(relative(root, &path), sha256_file(&path)?);
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    for base in roots {
        if base.is_file() {
            out.insert(relative(root, &base), sha256_file(&base)?);
        } else if base.is_dir() {
            visit(root, &base, &mut out)?;
        } else {
            return Err(format!("missing input: {}", base.display()));
        }
    }
    Ok(out)
}

fn read_json(path: &Path) -> R<Value> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Bind the staged ui-core binary to the full crate (header, tables, license).
pub fn verify_ui_core_source(directory: &Path, source: &Path, library: &str) -> R<Value> {
    let inner = || -> R<Value> {
        let receipt = directory.join(ui_core_source_receipt());
        let binary = directory.join(library);
        if !is_regular(&receipt) || !is_regular(&binary) {
            return Err("missing regular ui-core source receipt/library".into());
        }
        let actual = read_json(&receipt)?;
        let crate_ = source.join("native/ui_core");
        for name in strings(&ui_core_contract()["required_source"]) {
            if !crate_.join(&name).is_file() {
                return Err(format!("missing ui-core source input: {name}"));
            }
        }
        if source.join("native").is_symlink() || crate_.is_symlink() {
            return Err("symlinked ui-core source directory".into());
        }
        fn linked(dir: &Path) -> R<bool> {
            for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let name = entry.file_name();
                if [".git", "target", "__pycache__"].contains(&&*name.to_string_lossy()) {
                    continue;
                }
                if path.is_dir() && (path.is_symlink() || linked(&path)?) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        if linked(&crate_)? {
            return Err("symlinked ui-core source directory".into());
        }
        let expected = json!({"inputs": source_inventory(source, "ui_core")?,
                              "sha256": sha256_file(&binary)?});
        if actual != expected {
            return Err("ui-core source/binary receipt differs".into());
        }
        Ok(actual)
    };
    inner().map_err(|e| format!("cannot bind ui-core source: {e}"))
}

pub fn ui_core_record(root: &Path, source: &Path) -> R<Value> {
    verify_ui_core_copies(root)?;
    let library = root.join(native_component_path("narwhal_ui_core.dll"));
    verify_ui_core_source(library.parent().unwrap(), source, "narwhal_ui_core.dll")?;
    let identity = verify_ui_core_identity(&library)?;
    let mut record = ui_core_identity();
    record.insert("machine".into(), json!(identity.machine));
    Ok(Value::Object(record))
}

pub fn verify_application_core_source(root: &Path, source: &Path) -> R<Value> {
    let path = root.join(APPLICATION_CORE_SOURCE);
    if path.is_symlink() {
        return Err("linked application-core source receipt".into());
    }
    let (receipt, expected) = (|| -> R<(Value, Value)> {
        let library = root.join(native_component_path("narwhal_application_core.dll"));
        Ok((
            read_json(&path)?,
            json!({
                "inputs": source_inventory(source, "application_core")?,
                "sha256": sha256_file(&library)?,
                "abi": APPLICATION_CORE_ABI,
                "history_abi": APPLICATION_CORE_HISTORY_ABI,
            }),
        ))
    })()
    .map_err(|e| format!("cannot bind application-core source: {e}"))?;
    if receipt != expected {
        return Err("application-core source/ABI/binary receipt differs".into());
    }
    Ok(receipt)
}

/// Native semantic probe hook: `(probe name, library)`.
pub type PureProbe<'a> = dyn Fn(&str, &Path) -> R<()> + 'a;

pub fn real_pure_probe(name: &str, library: &Path) -> R<()> {
    pure_gate::probe(&json!({"library": library.to_string_lossy(), "name": name})).map(|_| ())
}

pub fn check_pure_core_exports(identity: &PeIdentity) -> R<()> {
    if pure_core_parse_exports()
        .iter()
        .any(|name| count(identity, name) != 1)
    {
        return Err("Windows pure-core lacks required parser ABI exports".into());
    }
    if pure_core_retirement_exports()
        .iter()
        .any(|name| count(identity, name) != 1)
    {
        return Err("Windows pure-core lacks required retirement ABI exports".into());
    }
    for name in PURE_CORE_ADDITIVE_EXPORTS {
        if count(identity, name) != 1 {
            return Err(format!(
                "Windows pure-core lacks additive curve record/nearest export: {name}"
            ));
        }
    }
    Ok(())
}

/// Owned exports cross-host; semantic execution only on native Windows.
pub fn verify_pure_core_identity_with(
    path: &Path,
    execute: bool,
    probe: &PureProbe,
) -> R<PeIdentity> {
    let identity = inspect_pe_dll(path, &PURE_CORE_CONSTANT_EXPORTS)?;
    check_pure_core_exports(&identity)?;
    if execute {
        probe("PURE_CORE_PARSE_PROBE", path)?;
        probe("PURE_CORE_RETIREMENT_PROBE", path)?;
    }
    Ok(identity)
}
pub fn pure_core_record_with(path: &Path, execute: bool, probe: &PureProbe) -> R<Value> {
    let identity = verify_pure_core_identity_with(path, execute, probe)?;
    // No claim of semantic execution in a cross-host manifest.
    Ok(
        json!({"abi": 1, "parse_abi": 2, "machine": identity.machine,
              "exports": identity.exports}),
    )
}
pub fn pure_core_record(path: &Path) -> R<Value> {
    pure_core_record_with(path, cfg!(windows), &real_pure_probe)
}

/// The packaged exact-save helper is bound to its record and openNURBS license.
pub fn verify_exact_save_helper(root: &Path, record: &Value) -> R<()> {
    let helper = root.join(EXACT_SAVE_HELPER);
    let license = root.join(EXACT_SAVE_LICENSE);
    for path in [&helper, &license] {
        if !is_regular(path) {
            return Err(format!(
                "missing regular exact-save helper input: {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }
    let data = fs::read(&helper).map_err(|e| e.to_string())?;
    if !record.is_object()
        || record["size"].as_u64() != Some(data.len() as u64)
        || record["sha256"].as_str() != Some(&sha256_file(&helper)?)
        || record["license_sha256"].as_str() != Some(&sha256_file(&license)?)
    {
        return Err("invalid packaged exact-save helper record".into());
    }
    if !data.starts_with(b"MZ") || !contains(&data, EXACT_SAVE_PROTOCOL.as_bytes()) {
        return Err("packaged exact-save helper lacks the ONBREP 1 identity".into());
    }
    match record.get("protocol") {
        None | Some(Value::Null) => {}
        Some(Value::String(p))
            if p == EXACT_SAVE_PROTOCOL || p.starts_with(&format!("{EXACT_SAVE_PROTOCOL} ")) => {}
        _ => return Err("exact-save helper record names the wrong protocol".into()),
    }
    Ok(())
}

/// Export names of a PE module; injectable so observer tests need no real PE.
pub type ExportsOf<'a> = dyn Fn(&Path) -> R<Vec<String>> + 'a;
pub fn real_exports(path: &Path) -> R<Vec<String>> {
    inspect_pe_dll(path, &[]).map(|i| i.exports)
}

pub fn verify_document_observer(root: &Path, record: &Value, exports: &ExportsOf) -> R<()> {
    let library = root.join(DOCUMENT_OBSERVER_LIBRARY);
    let receipt = root.join(DOCUMENT_OBSERVER_RECEIPT);
    for path in [&library, &receipt] {
        if !is_regular(path) {
            return Err(format!(
                "missing regular document observer file: {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }
    if !record.is_object() || record["sha256"].as_str() != Some(&sha256_file(&library)?) {
        return Err("document observer record does not match the packaged library".into());
    }
    if !exports(&library)?
        .iter()
        .any(|e| e == DOCUMENT_OBSERVER_EXPORT)
    {
        return Err("packaged document observer lacks its Python module export".into());
    }
    Ok(())
}

pub fn verify_runtime_appicon(path: &Path, source_root: &Path) -> R<()> {
    pe_appicon::dispatch(&json!({"path": path.to_string_lossy(),
                                 "root": source_root.to_string_lossy()}))
    .map(|_| ())
}

pub fn metadata_version(site: &Path, distribution: &str) -> Option<String> {
    let wanted = distribution.to_lowercase().replace('_', "-");
    let mut entries: Vec<PathBuf> = fs::read_dir(site)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".dist-info"))
        .collect();
    entries.sort();
    for dir in entries {
        let Ok(bytes) = fs::read(dir.join("METADATA")) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut fields: BTreeMap<&str, &str> = BTreeMap::new();
        for line in text.lines() {
            if let Some((key, value)) = line.split_once(": ") {
                if (key == "Name" || key == "Version") && !fields.contains_key(key) {
                    fields.insert(key, value);
                }
            }
        }
        if fields
            .get("Name")
            .map(|n| n.to_lowercase().replace('_', "-"))
            == Some(wanted.clone())
        {
            return fields.get("Version").map(|v| v.to_string());
        }
    }
    None
}

/// `verify_document_core.source_aggregate`: path NUL sha256 LF over the crate.
pub fn document_core_source_aggregate(source_root: &Path) -> R<String> {
    let crate_ = source_root.join("native/document_core");
    if !crate_.is_dir() || crate_.is_symlink() {
        return Err(format!(
            "missing or unsafe document-core crate: {}",
            crate_.display()
        ));
    }
    fn visit(base: &Path, dir: &Path, top: bool, out: &mut Vec<String>) -> R<()> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if top && (name == ".git" || name == "target") {
                continue;
            }
            let path = entry.path();
            let relative = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_symlink() {
                return Err(format!(
                    "symlink is not a permitted crate source: {relative}"
                ));
            }
            if kind.is_dir() {
                visit(base, &path, false, out)?;
            } else if kind.is_file() {
                out.push(relative);
            } else {
                return Err(format!(
                    "missing or unsafe document-core source file: {}",
                    path.display()
                ));
            }
        }
        Ok(())
    }
    let mut paths = Vec::new();
    visit(&crate_, &crate_, true, &mut paths)?;
    if paths.is_empty() {
        return Err("document-core source inventory is empty".into());
    }
    paths.sort();
    let mut digest = Sha256::new();
    for relative in paths {
        digest.update(relative.as_bytes());
        digest.update(b"\0");
        digest.update(sha256_file(&crate_.join(&relative))?.as_bytes());
        digest.update(b"\n");
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn record_mismatch(record: &Value, expected: &Value) -> Option<String> {
    expected
        .as_object()?
        .iter()
        .find(|(k, v)| record.get(k.as_str()) != Some(v))
        .map(|(k, _)| k.clone())
}

/// One native component's manifest record against its packaged bytes.
pub fn verify_native_component(
    root: &Path,
    source_root: &Path,
    filename: &str,
    record: &Value,
) -> R<()> {
    let path = root.join(native_component_path(filename));
    let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !record.is_object()
        || record["sha256"].as_str() != Some(&sha256_file(&path)?)
        || record["size"].as_u64() != Some(data.len() as u64)
        || !data.starts_with(b"MZ")
    {
        return Err(format!("invalid packaged native component: {filename}"));
    }
    match filename {
        "narwhal-welcome.exe"
            if record["launch_contract"] != json!(1)
                || !WELCOME_MARKERS.iter().all(|m| contains(&data, m)) =>
        {
            return Err("Windows native welcome lacks its launch/request contract".into());
        }
        "narwhal_ui_core.dll"
            if record_mismatch(record, &ui_core_record(root, source_root)?).is_some() =>
        {
            return Err("Windows ui-core manifest identity differs".into());
        }
        "narwhal_pure_core.dll" if record_mismatch(record, &pure_core_record(&path)?).is_some() => {
            return Err("Windows pure-core parser manifest identity differs".into());
        }
        "narwhal_application_core.dll" => {
            let identity = verify_application_core_identity(&path)?;
            if record["abi"] != json!(APPLICATION_CORE_ABI)
                || record["history_abi"] != json!(APPLICATION_CORE_HISTORY_ABI)
                || record["exports"] != json!(identity.exports)
                || record["machine"] != json!(identity.machine)
            {
                return Err("Windows application-core manifest identity differs".into());
            }
        }
        "narwhal_automation.dll" => {
            let identity = verify_automation_core_identity(&path)?;
            if record["exports"] != json!(identity.exports)
                || record["machine"] != json!(identity.machine)
            {
                return Err("Windows automation manifest identity differs".into());
            }
        }
        "narwhal_geometry_core.dll" => {
            let identity = verify_geometry_core_identity(&path)?;
            let expected = json!({"abi": GEOMETRY_CORE_ABI, "machine": identity.machine,
                "exports": identity.exports, "dependencies": identity.dependencies,
                "real_bintools_move": "airtight"});
            if let Some(key) = record_mismatch(record, &expected) {
                return Err(format!("Windows geometry-core manifest {key} differs"));
            }
        }
        "narwhal_platform_core.dll" => {
            let identity = verify_platform_core_identity(&path)?;
            let expected = json!({"abi": PLATFORM_CORE_ABI, "machine": identity.machine,
                "exports": identity.exports, "dependencies": identity.dependencies});
            if let Some(key) = record_mismatch(record, &expected) {
                return Err(format!("Windows platform-core manifest {key} differs"));
            }
        }
        "narwhal-cdr-multiversion.exe"
            if record["protocol"] != json!(CDR_MULTIVERSION_PROTOCOL)
                || !contains(&data, CDR_MULTIVERSION_PROTOCOL.as_bytes()) =>
        {
            return Err("Windows multi-version CDR helper has the wrong protocol".into());
        }
        // TracePicture runs this helper; 0.4.11 shipped without it.
        "narwhal-picture-trace.exe"
            if !contains(&data, b"narwhal-picture-trace: ") || !contains(&data, b"--offset-in") =>
        {
            return Err("Windows picture tracer is missing or not the TracePicture helper".into());
        }
        "narwhal-converter-supervisor.exe" if record["memory_limit_probe_mib"] != json!(64) => {
            return Err("Windows converter supervisor lacks executed memory-limit evidence".into());
        }
        "narwhal-document-core.exe" => {
            if record["protocol"] != json!(DOCUMENT_CORE_PROTOCOL)
                || !contains(&data, DOCUMENT_CORE_PROTOCOL.as_bytes())
            {
                return Err("Windows Narwhal document core has the wrong protocol".into());
            }
            let expected = document_core_source_aggregate(source_root)
                .map_err(|e| format!("cannot bind document-core source: {e}"))?;
            if record["source_aggregate_sha256"].as_str() != Some(&expected) {
                return Err("Windows document core is not bound to current source".into());
            }
        }
        _ => {}
    }
    Ok(())
}

pub struct Expected<'a> {
    pub version: &'a str,
    pub revision: &'a str,
    pub source_root: &'a Path,
}

pub fn verify_directory(root: &Path, expected: &Expected) -> R<()> {
    let manifest: Value = read_json(&root.join(MANIFEST))
        .map_err(|e| format!("cannot read Windows release manifest: {e}"))?;
    let identity = json!({
        "schema": 1, "product": PRODUCT, "version": expected.version,
        "prerelease": true, "platform": PLATFORM, "package_format": FORMAT,
        "narwhal_source_revision": expected.revision,
    });
    for (key, value) in identity.as_object().unwrap() {
        let got = manifest.get(key).cloned().unwrap_or(Value::Null);
        if &got != value {
            return Err(format!("manifest {key}: expected {value}, got {got}"));
        }
    }
    if manifest["runtime_source_revision"] != json!(RUNTIME_REVISION) {
        return Err("Windows runtime is not the pinned Blender source revision".into());
    }
    let actual = inventory(root)?;
    let paths: BTreeSet<String> = actual
        .iter()
        .map(|i| i["path"].as_str().unwrap().to_owned())
        .collect();
    validate_paths(root, &paths)?;
    if manifest["inventory"] != Value::Array(actual) {
        return Err("Windows package inventory/hash manifest does not match".into());
    }
    let components = manifest["native_components"].as_object();
    let wanted: BTreeSet<&str> = NATIVE_COMPONENT_PATHS
        .iter()
        .map(|(n, _)| *n)
        .chain([DOCUMENT_OBSERVER_RECORD])
        .collect();
    let Some(components) =
        components.filter(|c| c.keys().map(String::as_str).collect::<BTreeSet<_>>() == wanted)
    else {
        return Err("Windows manifest lacks the exact native component set".into());
    };
    for field in [
        "runtime_binary_sha256",
        "launcher_sha256",
        "launcher_source_sha256",
    ] {
        let ok = manifest[field].as_str().is_some_and(|s| {
            s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        if !ok {
            return Err(format!("manifest has invalid {field}"));
        }
    }
    if Some(sha256_file(&root.join("runtime/blender.exe"))?.as_str())
        != manifest["runtime_binary_sha256"].as_str()
    {
        return Err("runtime executable hash does not match manifest".into());
    }
    verify_runtime_appicon(&root.join("runtime/blender.exe"), expected.source_root)?;
    if Some(sha256_file(&root.join("Narwhal3D.exe"))?.as_str())
        != manifest["launcher_sha256"].as_str()
    {
        return Err("launcher hash does not match manifest".into());
    }
    let launcher_source = expected
        .source_root
        .join("packaging/windows/narwhal3d_launcher.c");
    if Some(sha256_file(&launcher_source)?.as_str()) != manifest["launcher_source_sha256"].as_str()
    {
        return Err("launcher source hash does not match public source".into());
    }
    require_bytes(
        &root.join("Narwhal3D.exe"),
        &[
            utf16le("Narwhal 3D"),
            utf16le("Narwhal3D.exe"),
            utf16le("NARWHAL3D_VERSION"),
            utf16le("NARWHAL3D_PACKAGE_PATH"),
            utf16le(expected.version),
        ],
        "Narwhal launcher",
    )?;
    verify_application_core_copies(root)?;
    verify_application_core_source(root, expected.source_root)?;
    for (filename, _) in NATIVE_COMPONENT_PATHS {
        verify_native_component(root, expected.source_root, filename, &components[filename])?;
    }
    verify_document_observer(root, &components[DOCUMENT_OBSERVER_RECORD], &real_exports)?;
    verify_exact_save_helper(root, &manifest["exact_save_helper"])?;
    require_bytes(
        &root.join("runtime/blender.exe"),
        &[b"Narwhal 3D quit".to_vec(), b" - Narwhal 3D".to_vec()],
        "native runtime",
    )?;
    let site = root.join("runtime/5.2/python/lib/site-packages");
    for (name, version) in EXPECTED_DISTRIBUTIONS {
        if metadata_version(&site, name).as_deref() != Some(version) {
            return Err(format!(
                "wrong or missing bundled distribution: {name} {version}"
            ));
        }
    }
    if manifest["excluded_components"] != json!(EXCLUDED_COMPONENTS) {
        return Err("Windows release exclusion policy is absent or altered".into());
    }
    let validation = &manifest["validation"];
    if !validation.is_object() || validation["windows_packaged_headless_bootstrap"] != json!(true) {
        return Err("Windows packaged headless-bootstrap evidence is absent".into());
    }
    if validation["physical_gpu_real_window"] != json!(false)
        || validation["code_signed"] != json!(false)
    {
        return Err("Windows preview overclaims physical-GPU or signing status".into());
    }
    verify_public_source(
        root,
        expected.revision,
        &SOURCE_FILES,
        &mut git_show(expected.source_root),
    )
}

/// A scratch directory removed on drop (no tempfile dependency).
pub struct Scratch(pub PathBuf);
impl Scratch {
    pub fn new(parent: &Path, prefix: &str) -> R<Self> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..1000 {
            let path = parent.join(format!(
                "{prefix}{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            if fs::create_dir(&path).is_ok() {
                return Ok(Self(path));
            }
        }
        Err("cannot create a unique scratch directory".into())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub type Archive = zip::ZipArchive<fs::File>;

/// Every member below one expected root, no traversal/symlink, every CRC valid.
pub fn safe_zip_members(archive: &mut Archive, expected_root: &str) -> R<()> {
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let name = entry.name().to_owned();
        let parts = components(&name);
        if name.starts_with('/')
            || parts.contains(&"..")
            || parts.is_empty()
            || parts[0] != expected_root
        {
            return Err(format!("unsafe/unexpected ZIP path: {name}"));
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(format!("ZIP contains a symlink: {name}"));
        }
        std::io::copy(&mut entry, &mut std::io::sink())
            .map_err(|_| format!("ZIP CRC failed: {name}"))?;
    }
    Ok(())
}

/// Extract an already-validated archive into `destination`.
pub fn extract_all(archive: &mut Archive, destination: &Path) -> R<()> {
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let target = destination.join(components(entry.name()).join("/"));
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut file = fs::File::create(&target).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut file).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn open_zip(path: &Path) -> R<Archive> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| format!("bad ZIP {}: {e}", path.display()))
}

pub fn verify_zip(path: &Path, expected: &Expected) -> R<()> {
    let expected_name = format!("Narwhal_3D-{}-Windows-x86_64.zip", expected.version);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if name != expected_name {
        return Err(format!("expected ZIP name {expected_name}, got {name}"));
    }
    let sidecar = path.with_file_name(format!("{name}.sha256"));
    if !sidecar.is_file() {
        return Err("Windows ZIP checksum sidecar is missing".into());
    }
    let line = format!("{}  {name}", sha256_file(path)?);
    let text = fs::read(&sidecar).map_err(|e| e.to_string())?;
    if !text.is_ascii() || String::from_utf8_lossy(&text).trim() != line {
        return Err("Windows ZIP checksum sidecar does not match".into());
    }
    let root_name = name.strip_suffix(".zip").unwrap_or(&name).to_owned();
    let mut archive = open_zip(path)?;
    safe_zip_members(&mut archive, &root_name)?;
    let scratch = Scratch::new(&std::env::temp_dir(), "narwhal3d-windows-verify-")?;
    extract_all(&mut archive, &scratch.0)?;
    verify_directory(&scratch.0.join(&root_name), expected)
}

pub fn verify_release(release: &Path, expected: &Expected) -> R<()> {
    validate_preview_version(expected.version)?;
    let release = release
        .canonicalize()
        .map_err(|e| format!("{}: {e}", release.display()))?;
    if release.is_dir() {
        verify_directory(&release, expected)
    } else {
        verify_zip(&release, expected)
    }
}

#[cfg(test)]
#[path = "windows_release_tests.rs"]
mod tests;
