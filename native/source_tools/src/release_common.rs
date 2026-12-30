//! Release helpers shared by the Linux and Windows release tools: hashing, file checks,
//! the prerelease version cap, the host build-feature marker, the application-core export
//! list, the ui-core release contract (`release_ui_core.json`) and source receipts.
//! Nothing here is specific to one platform's package layout.
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub type R<T> = Result<T, String>;

/// Helper programs every packaged host finds beside itself (`narwhal_host::packaged::sibling`,
/// the welcome's `launch_env`, the automation launcher): ONE list for every platform.
/// Linux (`linux_release::NATIVE_COMPONENTS`), macOS (`macos_release::HELPERS`) and Windows
/// (`windows_exact::required_files`, `<name>.exe`) verifiers all require each of them.
/// MEASURED (0.5.1 Windows ZIP, first upload): only the welcome was shipped, so Library,
/// TracePicture, PDF Pictures, the document core and automation were missing on Windows
/// while verify-exact passed, because its list was a separate, shorter copy.
pub const HOST_HELPERS: [&str; 6] = [
    "narwhal-library-core",
    "narwhal-picture-trace",
    "narwhal-document-core",
    "narwhal-welcome",
    "narwhal-automation",
    "narwhal-picture-pdf",
];
/// The PDF Picture renderer narwhal-picture-pdf runs from beside itself, built from
/// pinned Poppler source on every platform (Linux `packaging/linux-pdf.lock`, macOS
/// `packaging/macos-pdf.lock`, Windows `packaging/windows-pdf.lock`). Every verifier
/// requires both programs: without them PDF Pictures refuse at run time.
pub const PDF_RENDERER: [&str; 2] = ["pdfinfo", "pdftoppm"];
/// The packaged toolbar icon folder, below the package data root on every platform.
pub const ICONS_DIR: &str = "narwhal3d/icons";

/// The literal a release narwhal-host carries when built with both `exact` and `dialogs`
/// (`native/narwhal_host/src/build_features.rs`); found in the bytes, never executed, so a
/// cross-built host is checked on any machine.
pub const HOST_BUILD_FEATURES_MARKER: &[u8] = b"NARWHAL_HOST_BUILD_FEATURES_V1=exact,dialogs;";
/// The literal a host whose document layer links geometry_core carries
/// (`native/host_document/src/lib.rs` `GEOMETRY_CORE_MARKER`).
pub const HOSTDOC_GEOMETRY_CORE_MARKER: &[u8] = b"NARWHAL_HOSTDOC_GEOMETRY_CORE_V1=linked;";
/// host_document's fallback error, compiled in only when geometry_core is NOT linked.
/// MEASURED: the published 0.5.0 Windows host contains it (every exact operation failed).
pub const HOSTDOC_GEOMETRY_CORE_ABSENT: &[u8] = b"geometry_core not linked";

/// Refuses a host whose document layer was built without the exact OCCT kernel.
pub fn check_host_geometry_core(host: &[u8], name: &str) -> R<()> {
    if contains(host, HOSTDOC_GEOMETRY_CORE_ABSENT) {
        return Err(format!(
            "{name}: its document layer was built without geometry_core \
             (contains the \"geometry_core not linked\" fallback): exact Box/Loft/Boolean/STEP fail"
        ));
    }
    if !contains(host, HOSTDOC_GEOMETRY_CORE_MARKER) {
        return Err(format!(
            "{name}: lacks the host_document geometry-core marker (document layer not built with exact OCCT)"
        ));
    }
    Ok(())
}
pub const APPLICATION_CORE_ABI: u64 = 1;
pub const APPLICATION_CORE_HISTORY_ABI: u64 = 1;
pub const APPLICATION_CORE_EXPORTS: [&str; 47] = [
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
    // Layer commands.
    "nc_layer_plan",
    // Curvature (#978).
    "nc_session_set_curvature_target",
];

/// The ui-core release contract shared with the Linux builder.
pub fn ui_core_contract() -> &'static Value {
    static CONTRACT: OnceLock<Value> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        serde_json::from_str(include_str!("release_ui_core.json")).expect("ui-core contract")
    })
}
pub(crate) fn strings(value: &Value) -> Vec<String> {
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
pub fn ui_core_identity() -> Map<String, Value> {
    let mut identity = ui_core_contract()["identity"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    identity.insert("exports".into(), json!(ui_core_exports()));
    identity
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

/// Release versions are capped at 0.4.x or 0.5.x while Narwhal 3D is an early prerelease.
pub fn validate_preview_version(version: &str) -> R<()> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^0\.[45]\.(?:0|[1-9][0-9]*)(?:-[0-9A-Za-z][0-9A-Za-z._-]*)?$").unwrap()
    });
    if re.is_match(version) {
        Ok(())
    } else {
        Err(
            "release versions are capped at 0.4.x or 0.5.x while Narwhal 3D is an early prerelease"
                .into(),
        )
    }
}

/// Source inputs of a native crate (`linux_native_build::inventory`).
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
            root.join("native/document_mirror"),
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

pub(crate) fn read_json(path: &Path) -> R<Value> {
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

#[cfg(test)]
mod geometry_core_marker_tests {
    use super::*;

    /// The 0.5.0 Windows/macOS failure: a host carrying the fallback string (and no linked
    /// marker) is refused; one carrying only the linked marker passes; a host with neither
    /// (an older build) is refused too.
    #[test]
    fn a_host_document_without_geometry_core_is_refused() {
        let good = [HOST_BUILD_FEATURES_MARKER, HOSTDOC_GEOMETRY_CORE_MARKER].concat();
        assert_eq!(check_host_geometry_core(&good, "host"), Ok(()));
        let fallback = [
            HOST_BUILD_FEATURES_MARKER,
            b"geometry_core not linked (set NARWHAL_GEOMETRY_CORE_DIR)",
        ]
        .concat();
        assert!(check_host_geometry_core(&fallback, "host")
            .unwrap_err()
            .contains("not linked"));
        let both = [good.as_slice(), HOSTDOC_GEOMETRY_CORE_ABSENT].concat();
        assert!(check_host_geometry_core(&both, "host").is_err());
        let absent = [
            HOST_BUILD_FEATURES_MARKER,
            b"NARWHAL_HOSTDOC_GEOMETRY_CORE_V1=absent;",
        ]
        .concat();
        assert!(check_host_geometry_core(&absent, "host")
            .unwrap_err()
            .contains("marker"));
    }
}

#[cfg(test)]
mod host_helper_parity {
    use super::HOST_HELPERS;

    /// Every platform's verifier requires every helper: Linux by its component list,
    /// macOS by its bundle list, Windows by `required_files`.
    #[test]
    fn every_platform_requires_every_host_helper() {
        let windows = crate::windows_exact::required_files();
        for name in HOST_HELPERS {
            assert!(
                crate::linux_release::NATIVE_COMPONENTS.contains(&name),
                "Linux AppImage does not require {name}"
            );
            assert!(
                crate::macos_release::HELPERS.contains(&name),
                "macOS bundle does not require {name}"
            );
            assert!(
                windows.contains(&format!("{}/{name}.exe", crate::windows_exact::BIN)),
                "Windows release does not require {name}.exe"
            );
        }
    }

    /// PDF Pictures work on every platform: each verifier requires the renderer.
    #[test]
    fn every_platform_requires_the_pdf_renderer() {
        let windows = crate::windows_exact::required_files();
        let linux: Vec<String> = crate::linux_release::release_helper_paths()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        for name in super::PDF_RENDERER {
            assert!(
                linux.iter().any(|p| p.ends_with(&format!("/{name}"))),
                "Linux AppImage does not require {name}"
            );
            assert!(
                crate::macos_release::HELPERS.contains(&name),
                "macOS bundle does not require {name}"
            );
            assert!(
                windows.contains(&format!("{}/{name}.exe", crate::windows_exact::BIN)),
                "Windows release does not require {name}.exe"
            );
        }
        for licence in crate::windows_exact::PDF_LICENSES {
            assert!(windows.contains(&licence.to_string()), "{licence}");
        }
    }
}
