//! Linux x86_64 AppDir/AppImage release verification (formerly
//! `scripts/verify_linux_release.py`). Assembly lives in `linux_assemble`.
//!
//! The verifier executes the packaged binaries: native ABIs and the ui-core
//! contract run in isolated `rpc` children of this tool under the packaged
//! OCCT library path, pure-core probes run through `pure_gate`, and the bundled
//! CPython is executed only for what can only be proven inside it (its own
//! rhino3dm/OCP imports and the packaged Point command session).
pub use crate::windows_release::{
    is_regular, sha256_file, source_inventory, ui_core_identity, validate_preview_version,
    verify_ui_core_source, Scratch, R,
};
use crate::{
    bundle_deps::{u16_at, u32_at, u64_at},
    geometry_artifact_receipt, pdf_bundle, pure_gate, ui_core_probe,
    windows_release::{self as shared, APPLICATION_CORE_EXPORTS},
};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    os::unix::fs::{FileExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const PRODUCT: &str = "Narwhal 3D";
pub const PLATFORM: &str = "linux-x86_64";
pub const PACKAGE_FORMAT: &str = "appimage";
pub const RUNTIME_FLAVOR: &str = "native-narwhal-runtime";
pub const BLENDER_VERSION: &str = "5.2.2";
pub const BLENDER_SOURCE_COMMIT: &str = "d13f752e3b9c4f8c261cda552b1021f8bcc0382c";
pub const RUNTIME_BUILD_EPOCH_KEY: &str = "build_source_date_epoch";
pub const APPIMAGETOOL_VERSION: &str = "1.9.1";
pub const APPIMAGETOOL_SHA256: &str =
    "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0";
pub const APPIMAGE_RUNTIME_VERSION: &str = "20251108";
pub const APPIMAGE_RUNTIME_SHA256: &str =
    "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d";
pub const APP_ROOT_RELATIVE: &str = "usr/lib/narwhal3d";
pub const RUNTIME_RELATIVE: &str = "tools/blender-patched";
pub const NATIVE_COMPONENT_RELATIVE: &str = "runtime/linux-x86_64/bin";
pub const OCCT_LIB_RELATIVE: &str =
    "5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs";
/// Bundle-relative directory for packaged C/C++ runtime libraries that the
/// Blender runtime and the OCCT wheel would otherwise take from the host
/// (`packaging/linux-runtime-libs.lock.json`). The libstdc++/libgcc_s pair sits in
/// `lib/cxx`, which the welcome supervisor drops when the host's is newer.
pub const BUNDLED_LIB_RELATIVE: &str = "lib";
pub const BUNDLED_CXX_RELATIVE: &str = "lib/cxx";
/// The exact `LD_LIBRARY_PATH` (app-root relative) that `narwhal3d.sh` sets.
pub fn release_library_path() -> Vec<String> {
    vec![
        BUNDLED_CXX_RELATIVE.to_string(),
        BUNDLED_LIB_RELATIVE.to_string(),
        format!("{RUNTIME_RELATIVE}/{OCCT_LIB_RELATIVE}"),
    ]
}

/// ELFs started by a helper with its own, replacing `LD_LIBRARY_PATH`:
/// narwhal-picture-pdf runs pdfinfo/pdftoppm with `bin/pdf-libs` only.
pub fn release_helper_paths() -> Vec<crate::bundle_deps::HelperPath> {
    let pdf_libs = format!("{NATIVE_COMPONENT_RELATIVE}/pdf-libs");
    ["pdfinfo", "pdftoppm", "pdf-libs"]
        .iter()
        .map(|n| {
            (
                format!("{NATIVE_COMPONENT_RELATIVE}/{n}"),
                vec![pdf_libs.clone()],
            )
        })
        .collect()
}

/// Owner rule 2026-12-14: every non-glibc dependency of every packaged ELF
/// must resolve inside the package under the launcher's clean environment.
pub fn verify_bundle_self_contained(app_root: &Path) -> R<Value> {
    let report = crate::bundle_deps::check_bundle_with(
        app_root,
        &release_library_path(),
        &release_helper_paths(),
    )?;
    let problems = report["problems"].as_array().cloned().unwrap_or_default();
    if !problems.is_empty() {
        let shown: Vec<&str> = problems.iter().take(20).filter_map(Value::as_str).collect();
        return Err(format!(
            "package depends on {} unpackaged host librar(y/ies); first: {}",
            problems.len(),
            shown.join("; ")
        ));
    }
    Ok(report)
}

pub const CDR_MULTIVERSION_PROTOCOL: &str =
    "narwhal-cdr-multiversion 1 tracedraw 821ba154 read 16-18 write 17";
pub const DOCUMENT_CORE_PROTOCOL: &str = "narwhal-document-core 1";
pub const NATIVE_COMPONENTS: [&str; 16] = [
    "libnarwhal_cdr_core.so",
    "libnarwhal_geometry_core.so",
    "libnarwhal_platform_core.so",
    "libnarwhal_pure_core.so",
    "libnarwhal_selection_core.so",
    "narwhal-converter-supervisor",
    "narwhal-cdr-multiversion",
    "narwhal-document-core",
    "narwhal-welcome",
    "libnarwhal_automation.so",
    "narwhal-automation",
    "libnarwhal_application_core.so",
    "libnarwhal_ui_core.so",
    "narwhal-picture-trace",
    "narwhal-picture-pdf",
    "narwhal-library-core",
];
pub const PACKAGED_ACCELERATORS: [&str; 6] = [
    "libnarwhal_geometry_core.so",
    "libnarwhal_platform_core.so",
    "libnarwhal_pure_core.so",
    "libnarwhal_selection_core.so",
    "libnarwhal_application_core.so",
    "libnarwhal_ui_core.so",
];
pub const APPLICATION_CORE_HISTORY_ABI: u64 = 1;
pub const APPLICATION_CORE_SAVE_JOBS_ABI: u64 = 2;
/// `(library, ABI symbol, ABI)`.
pub const NATIVE_LIBRARY_ABIS: [(&str, &str, u64); 7] = [
    ("libnarwhal_application_core.so", "narwhal_session_abi", 1),
    ("libnarwhal_automation.so", "narwhal_workflow_abi", 1),
    ("libnarwhal_cdr_core.so", "narwhal_cdr_abi_version", 3),
    (
        "libnarwhal_geometry_core.so",
        "narwhal_geometry_core_abi_version",
        4,
    ),
    (
        "libnarwhal_platform_core.so",
        "narwhal_platform_core_abi_version",
        1,
    ),
    (
        "libnarwhal_pure_core.so",
        "narwhal_pure_core_abi_version",
        1,
    ),
    (
        "libnarwhal_selection_core.so",
        "narwhal_selection_core_abi_version",
        1,
    ),
];
/// Every semantic pure-core probe a packaged parser library must pass.
pub const PURE_CORE_PROBES: [&str; 13] = [
    "PURE_CORE_PARSE_PROBE",
    "PURE_CORE_RETIREMENT_PROBE",
    "PURE_CORE_CURVE_RECORD_HITS_PROBE",
    "PURE_CORE_POLYLINE_NEAREST_PROBE",
    "PURE_CORE_POLYLINE_SAMPLES_PROBE",
    "PURE_CORE_POLYCURVE_SAMPLES_PROBE",
    "PURE_CORE_REMOVE_JOIN_PROBE",
    "PURE_CORE_OFFSET_FIT_PROBE",
    "PURE_CORE_DXF_APPROX_PROBE",
    "PURE_CORE_SURFACE_OFFSET_PROBE",
    "PURE_CORE_PLANAR_AREA_PROBE",
    "PURE_CORE_SURFACE_GRID_PROBE",
    "PURE_CORE_SURFACE_DISPLAY_PROBE",
];
pub const MANIFEST_RELATIVE: &str = "usr/lib/narwhal3d/packaging/release-manifest.json";
pub const LOCK_RELATIVE: &str = "usr/lib/narwhal3d/packaging/linux-x86_64.lock.json";
pub const FORBIDDEN_PARTS: [&str; 6] = [
    "vendor",
    "More_Data",
    "ExamplePhotos",
    ".git",
    "bug_reports",
    "artifacts",
];
pub const EXCLUDED_APP_FILES: [&str; 1] = [concat!(
    "usr/lib/narwhal3d/narwhal3d/kernel/brep_",
    "writer.cpp"
)];
pub const EXCLUDED_APP_TREE: &str = "usr/lib/narwhal3d/narwhal3d/kernel/bin";
/// The only file allowed below kernel/bin: the exact-save helper, bound to its record.
pub const EXACT_SAVE_HELPER: &str =
    "usr/lib/narwhal3d/narwhal3d/kernel/bin/brep_writer-linux-x86_64";
pub const EXACT_SAVE_LICENSE: &str = "usr/lib/narwhal3d/licenses/openNURBS-LICENSE.txt";
pub const EXACT_SAVE_PROTOCOL: &str = "brep_writer ONBREP 1";
pub const DISTRIBUTIONS: [(&str, &str); 3] = [
    ("rhino3dm", "8.35.0"),
    ("cadquery-ocp-novtk", "8.0.1.0.0"),
    ("cadquery-ocp-proxy", "8.0.1.0.0"),
];
pub const REQUIRED_ARTIFACT_IDS: [&str; 6] = [
    "appimagetool",
    "appimage-runtime",
    "blender-runtime",
    "rhino3dm",
    "cadquery-ocp-novtk",
    "cadquery-ocp-proxy",
];
/// Ubuntu 22.04, the oldest standard-support LTS in 2026.
pub const MAX_HOST_GLIBC: (u32, u32) = (2, 35);
pub const REQUIRED_NOTICE_PATHS: [&str; 21] = [
    "usr/lib/narwhal3d/LICENSE",
    "usr/lib/narwhal3d/THIRD_PARTY_NOTICES",
    "usr/lib/narwhal3d/licenses",
    "usr/lib/narwhal3d/licenses/GPL-3.0-or-later.txt",
    "usr/lib/narwhal3d/licenses/rhino3dm-MIT.txt",
    "usr/lib/narwhal3d/licenses/OCP-Apache-2.0.txt",
    "usr/lib/narwhal3d/licenses/LGPL-2.1-or-later.txt",
    "usr/lib/narwhal3d/licenses/OCCT-exception-1.0.txt",
    "usr/lib/narwhal3d/licenses/AppImage-MIT.txt",
    "usr/lib/narwhal3d/licenses/openNURBS-LICENSE.txt",
    "usr/lib/narwhal3d/licenses/TraceDraw-MIT.txt",
    "usr/lib/narwhal3d/licenses/TraceDraw-Rust-Dependencies.txt",
    "usr/lib/narwhal3d/licenses/Native-Rust-Dependencies.txt",
    "usr/lib/narwhal3d/licenses/PictureTrace-Rust-Dependencies.txt",
    "usr/lib/narwhal3d/licenses/VectorCraft-MIT.txt",
    "usr/lib/narwhal3d/licenses/VectorCraft-Apache-2.0.txt",
    "usr/lib/narwhal3d/licenses/VectorCraft-NOTICE.txt",
    "usr/lib/narwhal3d/licenses/CPython-PSF-License.txt",
    "usr/lib/narwhal3d/licenses/application_core-OPENNURBS.txt",
    "usr/lib/narwhal3d/licenses/PDF-Poppler-NOTICE.txt",
    "usr/lib/narwhal3d/licenses/Runtime-Libraries-NOTICE.txt",
];
const REQUIRED_PAYLOAD_PATHS: [&str; 44] = [
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-host",
    "usr/lib/narwhal3d/runtime/linux-x86_64/lib/libnarwhal_geometry_core.so",
    ".DirIcon",
    "AppRun",
    "narwhal3d.desktop",
    "narwhal3d.png",
    "usr",
    "usr/lib",
    "usr/lib/narwhal3d",
    "usr/lib/narwhal3d/narwhal3d.sh",
    "usr/lib/narwhal3d/narwhal3d",
    "usr/lib/narwhal3d/launch/bootstrap.py",
    "usr/lib/narwhal3d/narwhal3d/kernel/bin/brep_writer-linux-x86_64",
    "usr/lib/narwhal3d/launch/check_native.py",
    "usr/lib/narwhal3d/launch/narwhal3d.desktop.in",
    "usr/lib/narwhal3d/launch/narwhal3d-3dm.xml",
    "usr/lib/narwhal3d/launch/narwhal3d.png",
    "usr/lib/narwhal3d/packaging/linux-x86_64.lock.json",
    "usr/lib/narwhal3d/packaging/linux-runtime-libs.lock.json",
    "usr/lib/narwhal3d/lib/cxx/libstdc++.so.6",
    "usr/lib/narwhal3d/lib/libz.so.1",
    "usr/lib/narwhal3d/packaging/README.md",
    "usr/lib/narwhal3d/packaging/NOTICES.md",
    "usr/lib/narwhal3d/tools/blender-patched/blender",
    "usr/lib/narwhal3d/tools/blender-patched/5.2/python/bin/python3.13",
    "usr/lib/narwhal3d/tools/blender-patched/.narwhal3d-native-runtime.json",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_ui_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_ui_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_application_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_application_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_automation.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-automation",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_cdr_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_geometry_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_platform_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_pure_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_selection_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_geometry_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_platform_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_pure_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_selection_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-converter-supervisor",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-cdr-multiversion",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-document-core",
];
/// Inputs hashed into the native runtime's provenance marker by
/// `scripts/build_blender_linux.sh` (unchanged by this port).
pub const PATCH_INPUTS: [&str; 47] = [
    "blender_patches/apply_narwhal3d_branding.py",
    "blender_patches/apply_deferred_first_present.py",
    "blender_patches/apply_statusbar_height.rs",
    "blender_patches/narwhal3d_app_icon.svg",
    "blender_patches/narwhal3d_window_icons.json",
    "blender_patches/apply_window_overlay.rs",
    "blender_patches/apply_preclose.rs",
    "blender_patches/apply_host_core.rs",
    "blender_patches/apply_native_startup.rs",
    "blender_patches/apply_native_painter.rs",
    "blender_patches/native_painter/WM_narwhal_painter.hh",
    "blender_patches/native_painter/wm_narwhal_painter.cc",
    "blender_patches/native_painter/bpy_narwhal_painter.hh",
    "blender_patches/native_painter/bpy_narwhal_painter.cc",
    "native/host_core/.gitignore",
    "native/host_core/Cargo.toml",
    "native/host_core/Cargo.lock",
    "native/host_core/README.md",
    "native/host_core/src/lib.rs",
    "native/host_core/src/scheduler.rs",
    "native/host_core/src/timers.rs",
    "native/host_core/tests/scheduler.rs",
    "native/host_core/tests/timers.rs",
    "native/host_core/src/services.rs",
    "native/host_core/tests/services.rs",
    "native/host_core/src/input.rs",
    "native/host_core/tests/input.rs",
    "native/host_core/src/startup.rs",
    "native/host_core/tests/startup.rs",
    "native/host_core/src/scene.rs",
    "native/host_core/tests/scene.rs",
    "native/host_core/host/test_support/WM_api.hh",
    "native/host_core/include/host_core.h",
    "native/host_core/tests/abi.c",
    "native/host_core/host/WM_narwhal_host_core.hh",
    "native/host_core/host/wm_narwhal_host_core.cc",
    "native/host_core/host/wm_narwhal_hooks.cc",
    "native/host_core/host/WM_narwhal_startup.hh",
    "native/host_core/host/wm_narwhal_startup.cc",
    "native/host_core/host/wm_narwhal_scene.cc",
    "native/host_core/host/README.md",
    "native/host_core/host/tests.rs",
    "native/host_core/host/test_support/BKE_context.hh",
    "native/host_core/host/test_support/BLI_threads.h",
    "native/host_core/host/test_support/WM_types.hh",
    "native/host_core/host/test_support/DNA_windowmanager_types.h",
    "native/host_core/host/test_support/witness.cc",
];
pub const WELCOME_MARKERS: [&[u8]; 7] = [
    b"--runtime is required",
    b"--bootstrap is required",
    b"NARWHAL3D_WELCOME_REQUEST",
    b"NARWHAL3D_VERSION",
    b"releases?per_page=20",
    b"download sha256 does not match",
    b"could not atomically replace current AppImage",
];
pub const RUNTIME_MARKERS: [&[u8]; 5] = [
    b"NARWHAL_HOST_CORE_PILOT_V1",
    b"NARWHAL_NATIVE_STARTUP_V1",
    b"NARWHAL_NATIVE_PAINTER_V1",
    b" - Narwhal 3D",
    b"Narwhal 3D quit",
];
/// Every function the patched runtime exports by name (`blender_patches/apply_host_core.rs`).
pub const REQUIRED_RUNTIME_EXPORTS: [&str; 23] = [
    "narwhal_host_core_clipboard_get",
    "narwhal_host_core_clipboard_set",
    "narwhal_host_core_input_capture",
    "narwhal_host_core_input_register",
    "narwhal_host_core_input_release",
    "narwhal_host_core_input_unregister",
    "narwhal_host_core_redraw_request",
    "narwhal_host_core_service_register",
    "narwhal_host_core_service_unregister",
    "narwhal_host_core_timer_cancel",
    "narwhal_host_core_timer_schedule",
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
/// `host_core.h`: `NH_ABI_VERSION`, `NH_MALFORMED` and `NH_VERSION_MISMATCH`.
pub const HOST_CORE_ABI: u32 = 1;
pub const HOST_CORE_MALFORMED: u32 = 1;
pub const HOST_CORE_VERSION_MISMATCH: u32 = 2;
const HOST_CORE_PROBE_TAG: &str = "NARWHAL_HOST_CORE_ABI";
/// Host check: only the bundled CPython can prove its own wheel imports.
pub const DEPENDENCY_PROBE: &str = "import importlib.metadata as m, json, sys, rhino3dm, OCP\n\
print(json.dumps({'python': list(sys.version_info[:2]), 'rhino3dm': m.version('rhino3dm'), \
'cadquery-ocp-novtk': m.version('cadquery-ocp-novtk'), \
'cadquery-ocp-proxy': m.version('cadquery-ocp-proxy')}, sort_keys=True))\n";
/// Host check: a real Point session through the packaged Python adapter and core.
pub const COMMAND_SESSION_PROBE: &str = "import sys, types\n\
sys.path.insert(0, sys.argv[1])\n\
from narwhal3d import native_command as n\n\
plane = types.SimpleNamespace(origin=(0.0, 0.0, 0.0), xaxis=(1.0, 0.0, 0.0), yaxis=(0.0, 1.0, 0.0), zaxis=(0.0, 0.0, 1.0))\n\
s = n.Session(n.COMMAND_POINT, 0, plane, 'Millimeters')\n\
r = s.feed(n.INPUT_TEXT, '1,2,3', 0, plane, 'Millimeters')\n\
s.close()\n\
print(s.first.prompt, r.transition, r.effect_kind, r.point, sep='|')\n";
pub const COMMAND_SESSION_EXPECTED: &str = "Location of point object:|2|1|(1.0, 2.0, 3.0)";

pub type Env = BTreeMap<String, String>;
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Every effect on the host. The default methods are the production behaviour;
/// the unit tests override individual methods to inject faults.
pub trait Host {
    fn run(&self, args: &[String], cwd: Option<&Path>, env: Option<&Env>, seconds: u64) -> R<Out> {
        let cwd = cwd
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let (code, stdout, stderr) = pure_gate::execute(args, &cwd, env, None, seconds)?;
        Ok(Out {
            code,
            stdout,
            stderr,
        })
    }
    fn pure_probe(&self, name: &str, library: &Path, env: Option<&Env>) -> R<Value> {
        let mut request = json!({"library": library.to_string_lossy(), "name": name});
        if let Some(env) = env {
            request["environment"] = json!(env);
        }
        pure_gate::probe(&request)
    }
    /// `(name, library, ABI symbol, required exports)` -> executed ABI per name.
    fn abi_probe(&self, specs: &[(String, PathBuf, String, Vec<String>)], env: &Env) -> R<Value> {
        let specs: Vec<Value> = specs
            .iter()
            .map(|(n, p, s, e)| json!([n, p.to_string_lossy(), s, e]))
            .collect();
        ui_core_probe::child_rpc(
            &json!({"op": "linux_abi_probe", "specs": specs}),
            Some(env),
            30,
        )
    }
    fn ui_core_probe(&self, library: &Path, env: Option<&Env>) -> R<Value> {
        ui_core_probe::probe_path(library, env)
    }
    fn geometry(&self, request: Value) -> R<Value> {
        geometry_artifact_receipt::dispatch(&request)
    }
    fn pdf(&self, request: Value) -> R<Value> {
        pdf_bundle::dispatch(&request)
    }
}
pub struct RealHost;
impl Host for RealHost {}

/// Run to completion; a nonzero exit is an error carrying stderr.
pub fn run_checked(
    host: &dyn Host,
    args: &[String],
    cwd: Option<&Path>,
    env: Option<&Env>,
    seconds: u64,
) -> R<Out> {
    let out = host.run(args, cwd, env, seconds)?;
    if out.code != 0 {
        let detail = if out.stderr.trim().is_empty() {
            out.stdout.trim()
        } else {
            out.stderr.trim()
        };
        return Err(format!(
            "{} exited {}: {detail}",
            args.first().map(String::as_str).unwrap_or(""),
            out.code
        ));
    }
    Ok(out)
}
pub fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}
pub fn os_env() -> Env {
    std::env::vars().collect()
}

/// `rpc` op `linux_abi_probe`: runs inside the isolated child.
pub fn abi_probe_child(request: &Value) -> R<Value> {
    let mut libraries = Vec::new();
    let mut results = Map::new();
    for spec in request["specs"].as_array().ok_or("specs missing")? {
        let (Some(name), Some(path), Some(symbol)) =
            (spec[0].as_str(), spec[1].as_str(), spec[2].as_str())
        else {
            return Err("invalid ABI probe spec".into());
        };
        // SAFETY: loading the candidate packaged library is this probe's purpose.
        let lib = unsafe { libloading::Library::new(path) }.map_err(|e| e.to_string())?;
        for export in spec[3].as_array().into_iter().flatten() {
            let export = export.as_str().ok_or("invalid export")?;
            unsafe { lib.get::<unsafe extern "C" fn()>(export.as_bytes()) }
                .map_err(|e| e.to_string())?;
        }
        let abi: unsafe extern "C" fn() -> u32 =
            *unsafe { lib.get::<unsafe extern "C" fn() -> u32>(symbol.as_bytes()) }
                .map_err(|e| e.to_string())?;
        results.insert(name.to_owned(), json!(unsafe { abi() }));
        libraries.push(lib);
    }
    Ok(Value::Object(results))
}

/// Search a large binary for an exact marker without loading it whole.
pub fn binary_contains(path: &Path, marker: &[u8]) -> R<bool> {
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buffer = vec![0u8; 1 << 20];
    let mut overlap: Vec<u8> = Vec::new();
    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(false);
        }
        let mut data = std::mem::take(&mut overlap);
        data.extend_from_slice(&buffer[..n]);
        if shared::contains(&data, marker) {
            return Ok(true);
        }
        let keep = marker.len().saturating_sub(1).min(data.len());
        overlap = data[data.len() - keep..].to_vec();
    }
}

/// An optional nonnegative epoch; booleans, strings and negatives are refused.
pub fn validate_optional_epoch(value: &Value, description: &str) -> R<Option<u64>> {
    match value {
        Value::Null => Ok(None),
        Value::Number(n) if n.is_u64() => Ok(n.as_u64()),
        _ => Err(format!(
            "{description} must be null or a nonnegative integer"
        )),
    }
}

pub fn read_json_object(path: &Path, description: &str) -> R<Map<String, Value>> {
    let value: Value = fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        .map_err(|e| format!("cannot read {description} {}: {e}", path.display()))?;
    match value {
        Value::Object(m) => Ok(m),
        _ => Err(format!(
            "{description} must be a JSON object: {}",
            path.display()
        )),
    }
}

/// `PurePosixPath.is_relative_to`.
pub fn under(path: &str, base: &str) -> bool {
    path == base || path.starts_with(&format!("{base}/"))
}

pub fn is_excluded_app_payload(path: &str) -> bool {
    EXCLUDED_APP_FILES.contains(&path)
        || (path != EXCLUDED_APP_TREE
            && path != EXACT_SAVE_HELPER
            && under(path, EXCLUDED_APP_TREE))
}

/// A canonical, AppDir-relative manifest path.
pub fn checked_relative(value: &str) -> R<String> {
    if value.is_empty() || value.starts_with('/') || value.contains('\\') {
        return Err(format!("unsafe manifest path: {value:?}"));
    }
    let parts: Vec<&str> = value.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == ".") || value == ".." || parts.contains(&"..") {
        return Err(format!("non-canonical manifest path: {value:?}"));
    }
    if parts.iter().any(|p| FORBIDDEN_PARTS.contains(p)) {
        return Err(format!("forbidden private path in release: {value}"));
    }
    if is_excluded_app_payload(value) {
        return Err(format!(
            "excluded private application payload in release: {value}"
        ));
    }
    let tools = "usr/lib/narwhal3d/tools";
    if under(value, tools) && value != tools && !under(value, &format!("{tools}/blender-patched")) {
        return Err(format!("unexpected tools payload in release: {value}"));
    }
    Ok(value.to_owned())
}

/// Every entry below `root` (not following symlinks), sorted by relative POSIX path.
pub fn walk(root: &Path) -> R<Vec<(String, PathBuf, fs::Metadata)>> {
    fn visit(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf, fs::Metadata)>) -> R<()> {
        for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            let relative = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let descend = meta.is_dir();
            out.push((relative, path.clone(), meta));
            if descend {
                visit(base, &path, out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}
pub fn mode_text(meta: &fs::Metadata) -> String {
    format!("{:04o}", meta.permissions().mode() & 0o7777)
}

/// The exact filesystem inventory recorded by the assembler.
pub fn actual_inventory(appdir: &Path) -> R<BTreeMap<String, Value>> {
    let root = appdir.canonicalize().map_err(|e| e.to_string())?;
    let mut result = BTreeMap::new();
    for (relative, path, meta) in walk(appdir)? {
        checked_relative(&relative)?;
        if relative == MANIFEST_RELATIVE {
            continue;
        }
        let mut entry = json!({"path": relative, "mode": mode_text(&meta)});
        let kind = meta.file_type();
        if kind.is_symlink() {
            if relative == EXCLUDED_APP_TREE {
                return Err("excluded kernel/bin path must not be a symlink".into());
            }
            if under(&relative, "usr/lib/narwhal3d/licenses") {
                return Err(format!(
                    "symlink is not allowed in bundled licenses: {relative}"
                ));
            }
            let target = fs::read_link(&path).map_err(|e| e.to_string())?;
            let target_text = target.to_string_lossy().into_owned();
            if target.is_absolute() {
                return Err(format!("absolute symlink: {relative} -> {target_text}"));
            }
            let resolved = path
                .canonicalize()
                .map_err(|_| format!("broken symlink: {relative} -> {target_text}"))?;
            if !resolved.starts_with(&root) {
                return Err(format!(
                    "symlink escapes AppDir: {relative} -> {target_text}"
                ));
            }
            entry["type"] = json!("symlink");
            entry["target"] = json!(target_text);
        } else if kind.is_dir() {
            entry["type"] = json!("directory");
        } else if kind.is_file() {
            entry["type"] = json!("file");
            entry["size"] = json!(meta.size());
            entry["sha256"] = json!(sha256_file(&path)?);
        } else {
            return Err(format!("unsupported filesystem entry: {relative}"));
        }
        result.insert(relative, entry);
    }
    Ok(result)
}

pub fn expected_inventory(manifest: &Map<String, Value>) -> R<BTreeMap<String, Value>> {
    let entries = manifest
        .get("inventory")
        .and_then(Value::as_array)
        .ok_or("release manifest inventory is not a list")?;
    let mut result = BTreeMap::new();
    for entry in entries {
        let path = entry["path"]
            .as_str()
            .filter(|_| entry.is_object())
            .ok_or("release manifest contains an invalid inventory entry")?;
        checked_relative(path)?;
        if path == MANIFEST_RELATIVE {
            return Err("release manifest must not recursively inventory itself".into());
        }
        if result.contains_key(path) {
            return Err(format!("duplicate inventory path: {path}"));
        }
        result.insert(path.to_owned(), entry.clone());
    }
    Ok(result)
}

/// The GLIBC symbol versions named in `readelf` text.
pub fn glibc_versions(text: &str) -> BTreeSet<(u32, u32)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\bGLIBC_([0-9]+)\.([0-9]+)\b").unwrap())
        .captures_iter(text)
        .filter_map(|c| Some((c[1].parse().ok()?, c[2].parse().ok()?)))
        .collect()
}
pub fn format_glibc(version: (u32, u32)) -> String {
    format!("{}.{}", version.0, version.1)
}
fn on_path(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(program))
            .find(|p| p.is_file())
    })
}

/// The newest GLIBC symbol referenced by regular ELF files below `root`.
/// Symlinks are skipped (their in-tree targets are scanned); an ELF `readelf`
/// refuses is an error, never an uninspected payload.
pub fn scan_runtime_glibc(root: &Path, host: &dyn Host) -> R<((u32, u32), PathBuf)> {
    let readelf = on_path("readelf")
        .ok_or("readelf is required to certify the AppImage host glibc baseline")?;
    let mut newest = (0, 0);
    let mut newest_path = None;
    let mut elf_count = 0;
    for (_, path, meta) in walk(root)? {
        if !meta.is_file() {
            continue;
        }
        let mut magic = [0u8; 4];
        let read = fs::File::open(&path)
            .and_then(|mut f| f.read(&mut magic))
            .map_err(|e| format!("cannot inspect runtime file {}: {e}", path.display()))?;
        if read != 4 || &magic != b"\x7fELF" {
            continue;
        }
        elf_count += 1;
        let out = host
            .run(
                &[
                    readelf.to_string_lossy().into_owned(),
                    "--version-info".into(),
                    path.to_string_lossy().into_owned(),
                ],
                None,
                None,
                60,
            )
            .map_err(|e| format!("readelf failed for {}: {e}", path.display()))?;
        if out.code != 0 {
            let detail = if out.stderr.trim().is_empty() {
                out.stdout
            } else {
                out.stderr
            };
            return Err(format!(
                "readelf refused runtime ELF {}: {}",
                path.display(),
                detail.trim()
            ));
        }
        if let Some(max) = glibc_versions(&out.stdout).into_iter().max() {
            if max > newest {
                newest = max;
                newest_path = Some(path);
            }
        }
    }
    let Some(path) = newest_path.filter(|_| elf_count > 0) else {
        return Err("runtime contains no inspectable ELF with a GLIBC requirement".into());
    };
    if newest > MAX_HOST_GLIBC {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        return Err(format!(
            "runtime requires GLIBC_{} in {}; AppImage host baseline is capped at GLIBC_{}",
            format_glibc(newest),
            relative.display(),
            format_glibc(MAX_HOST_GLIBC)
        ));
    }
    Ok((newest, path))
}

pub struct Expected<'a> {
    pub version: &'a str,
    pub revision: &'a str,
    pub source_date_epoch: Option<u64>,
    /// Public checkout the ui-core and geometry source receipts are bound to.
    pub source_root: &'a Path,
}

fn sha256_hex(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

pub fn verify_identity(
    manifest: &Map<String, Value>,
    expected: &Expected,
) -> R<Map<String, Value>> {
    validate_preview_version(expected.version)?;
    if manifest.get("schema") != Some(&json!(1)) {
        return Err("unsupported release manifest schema".into());
    }
    let identity = manifest
        .get("identity")
        .and_then(Value::as_object)
        .ok_or("release manifest has no identity object")?;
    let mut pins = vec![
        ("product", json!(PRODUCT)),
        ("version", json!(expected.version)),
        ("platform", json!(PLATFORM)),
        ("package_format", json!(PACKAGE_FORMAT)),
        ("app_root", json!(APP_ROOT_RELATIVE)),
        ("runtime_flavor", json!(RUNTIME_FLAVOR)),
        ("blender_version", json!(BLENDER_VERSION)),
        ("runtime_source_commit", json!(BLENDER_SOURCE_COMMIT)),
        ("appimagetool_version", json!(APPIMAGETOOL_VERSION)),
        ("appimagetool_sha256", json!(APPIMAGETOOL_SHA256)),
        ("appimage_runtime_version", json!(APPIMAGE_RUNTIME_VERSION)),
        ("appimage_runtime_sha256", json!(APPIMAGE_RUNTIME_SHA256)),
        ("source_revision", json!(expected.revision.to_lowercase())),
        ("max_host_glibc", json!(format_glibc(MAX_HOST_GLIBC))),
    ];
    if let Some(epoch) = expected.source_date_epoch {
        pins.push(("source_date_epoch", json!(epoch)));
    }
    for (key, value) in pins {
        let actual = identity.get(key).unwrap_or(&Value::Null);
        if actual != &value {
            return Err(format!(
                "release identity {key:?}: expected {value}, got {actual}"
            ));
        }
    }
    if !identity.get("source_date_epoch").is_some_and(Value::is_u64) {
        return Err("release identity has an invalid source_date_epoch".into());
    }
    let Some(runtime_epoch) = identity.get("runtime_build_source_date_epoch") else {
        return Err("release identity lacks runtime_build_source_date_epoch".into());
    };
    validate_optional_epoch(
        runtime_epoch,
        "release identity runtime_build_source_date_epoch",
    )?;
    let parsed = identity
        .get("runtime_required_glibc")
        .and_then(Value::as_str)
        .map(|s| glibc_versions(&format!("GLIBC_{s}")))
        .unwrap_or_default();
    if parsed.len() != 1 || parsed.iter().any(|v| *v > MAX_HOST_GLIBC) {
        return Err("release identity has an invalid runtime_required_glibc".into());
    }
    for field in [
        "lock_sha256",
        "runtime_patch_aggregate_sha256",
        "runtime_binary_sha256",
    ] {
        if !identity.get(field).is_some_and(sha256_hex) {
            return Err(format!("release identity has an invalid {field}"));
        }
    }
    if !identity
        .get("runtime_build_timestamp_utc")
        .and_then(Value::as_str)
        .is_some_and(|s| s.ends_with('Z'))
    {
        return Err("release identity has an invalid native runtime build timestamp".into());
    }
    if manifest.get("excluded_components") != Some(&json!(["optional-converters"])) {
        return Err("release exclusion policy is absent or altered".into());
    }
    Ok(identity.clone())
}

pub fn lock_artifacts(lock: &Map<String, Value>) -> R<BTreeMap<String, Value>> {
    let artifacts = lock
        .get("artifacts")
        .and_then(Value::as_array)
        .ok_or("bundled lock has no artifact list")?;
    let mut result = BTreeMap::new();
    for item in artifacts {
        match item["id"].as_str() {
            Some(id) if item.is_object() && !result.contains_key(id) => {
                result.insert(id.to_owned(), item.clone());
            }
            _ => return Err("bundled lock contains an invalid or duplicate artifact".into()),
        }
    }
    if result.keys().map(String::as_str).collect::<BTreeSet<_>>()
        != REQUIRED_ARTIFACT_IDS.into_iter().collect()
    {
        return Err("bundled lock artifact set is incomplete or unexpected".into());
    }
    Ok(result)
}

pub fn development_runtime() -> Value {
    json!({"purpose": "development-bootstrap-only", "flavor": "official-blender-runtime",
           "blender_version": BLENDER_VERSION, "bundle_path": "tools/blender-5.2.2-linux-x64"})
}
pub fn appimagetool_entry_ok(entry: &Value) -> bool {
    entry["version"] == json!(APPIMAGETOOL_VERSION)
        && entry["filename"] == json!("appimagetool-x86_64.AppImage")
        && entry["sha256"] == json!(APPIMAGETOOL_SHA256)
        && entry["executable"] == json!(true)
}
pub fn appimage_runtime_entry_ok(entry: &Value) -> bool {
    entry["kind"] == json!("appimage-runtime")
        && entry["version"] == json!(APPIMAGE_RUNTIME_VERSION)
        && entry["filename"] == json!("runtime-x86_64")
        && entry["sha256"] == json!(APPIMAGE_RUNTIME_SHA256)
}
/// path NUL sha256 LF over the sorted patch inputs.
pub fn patch_aggregate(records: &[(String, String)]) -> String {
    let mut aggregate = Sha256::new();
    for (name, digest) in records {
        aggregate.update(name.as_bytes());
        aggregate.update(b"\0");
        aggregate.update(digest.as_bytes());
        aggregate.update(b"\n");
    }
    format!("{:x}", aggregate.finalize())
}
pub fn sorted_patch_inputs() -> Vec<&'static str> {
    let mut names = PATCH_INPUTS.to_vec();
    names.sort_unstable();
    names
}

pub fn verify_lock_and_markers(
    appdir: &Path,
    identity: &Map<String, Value>,
    host: &dyn Host,
) -> R<()> {
    let lock_path = appdir.join(LOCK_RELATIVE);
    if !is_regular(&lock_path) {
        return Err("bundled artifact lock is missing or is a symlink".into());
    }
    let raw = fs::read(&lock_path).map_err(|e| e.to_string())?;
    if Some(&json!(format!("{:x}", Sha256::digest(&raw)))) != identity.get("lock_sha256") {
        return Err("bundled artifact lock hash does not match release identity".into());
    }
    let lock = read_json_object(&lock_path, "artifact lock")?;
    if lock.get("schema") != Some(&json!(1))
        || lock.get("product") != Some(&json!(PRODUCT))
        || lock.get("platform") != Some(&json!(PLATFORM))
    {
        return Err("bundled lock has the wrong identity".into());
    }
    if lock.get("runtime") != Some(&development_runtime()) {
        return Err("bundled lock must identify the official runtime as development-only".into());
    }
    let artifacts = lock_artifacts(&lock)?;
    if !appimagetool_entry_ok(&artifacts["appimagetool"]) {
        return Err("bundled appimagetool lock entry is not the required 1.9.1 artifact".into());
    }
    if !appimage_runtime_entry_ok(&artifacts["appimage-runtime"]) {
        return Err("bundled lock has the wrong AppImage type2 runtime".into());
    }
    let runtime = appdir.join(APP_ROOT_RELATIVE).join(RUNTIME_RELATIVE);
    let (glibc, _) = scan_runtime_glibc(&runtime, host)?;
    if Some(&json!(format_glibc(glibc))) != identity.get("runtime_required_glibc") {
        return Err("measured runtime GLIBC requirement differs from release identity".into());
    }
    for official in [".narwhal3d-runtime.json", ".narwhal3d-artifact.json"] {
        if fs::symlink_metadata(runtime.join(official)).is_ok() {
            return Err(format!(
                "official development runtime marker is forbidden: {official}"
            ));
        }
    }
    let marker = read_json_object(
        &runtime.join(".narwhal3d-native-runtime.json"),
        "native runtime provenance marker",
    )?;
    if marker.contains_key("source_date_epoch") {
        return Err("native runtime marker uses deprecated ambiguous source_date_epoch".into());
    }
    let Some(epoch) = marker.get(RUNTIME_BUILD_EPOCH_KEY) else {
        return Err("native runtime marker lacks build_source_date_epoch".into());
    };
    validate_optional_epoch(epoch, "native build_source_date_epoch")?;
    let field = |key: &str| identity.get(key).cloned().unwrap_or(Value::Null);
    for (key, value) in [
        ("schema", json!(1)),
        ("product", json!(PRODUCT)),
        ("platform", json!(PLATFORM)),
        ("runtime_flavor", json!(RUNTIME_FLAVOR)),
        ("blender_version", json!(BLENDER_VERSION)),
        ("blender_source_commit", json!(BLENDER_SOURCE_COMMIT)),
        (
            "build_source_date_epoch",
            field("runtime_build_source_date_epoch"),
        ),
        ("build_timestamp_utc", field("runtime_build_timestamp_utc")),
        (
            "patch_aggregate_sha256",
            field("runtime_patch_aggregate_sha256"),
        ),
        ("binary_sha256", field("runtime_binary_sha256")),
    ] {
        if marker.get(key).unwrap_or(&Value::Null) != &value {
            return Err(format!(
                "native runtime marker field {key:?} is inconsistent"
            ));
        }
    }
    let inputs = marker.get("patch_inputs").and_then(Value::as_array);
    let names: Option<Vec<&str>> = inputs.map(|items| {
        items
            .iter()
            .filter(|i| i.is_object())
            .map(|i| i["path"].as_str().unwrap_or("\0"))
            .collect()
    });
    if names.as_deref() != Some(&sorted_patch_inputs()[..]) {
        return Err("native runtime marker has an incomplete or unordered patch input list".into());
    }
    let mut records = Vec::new();
    for item in inputs.unwrap() {
        if !item.is_object() {
            return Err("native runtime marker has an invalid patch input".into());
        }
        match (item["path"].as_str(), &item["sha256"]) {
            (Some(name), digest) if sha256_hex(digest) => {
                records.push((name.to_owned(), digest.as_str().unwrap().to_owned()))
            }
            _ => return Err("native runtime marker has an invalid patch hash".into()),
        }
    }
    if Some(&json!(patch_aggregate(&records))) != marker.get("patch_aggregate_sha256") {
        return Err("native runtime patch aggregate does not match its input hashes".into());
    }
    let binary = runtime.join("blender");
    if marker.get("binary_sha256") != Some(&json!(sha256_file(&binary)?)) {
        return Err("native runtime binary hash does not match provenance".into());
    }
    if !marker
        .get("version_first_line")
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with("Narwhal 3D 5.2.2"))
    {
        return Err("native runtime marker has the wrong version banner".into());
    }
    for (marker_bytes, message) in [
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
        if !binary_contains(&binary, marker_bytes)? {
            return Err(message.into());
        }
    }
    if !binary_contains(&binary, RUNTIME_MARKERS[3])?
        || !binary_contains(&binary, RUNTIME_MARKERS[4])?
    {
        return Err("native runtime binary lacks required Narwhal title/quit markers".into());
    }
    Ok(())
}

fn exactly_one(text: &str, prefix: &str, expected_line: &str, what: &str) -> R<()> {
    let lines: Vec<&str> = text.lines().filter(|l| l.starts_with(prefix)).collect();
    if lines != [expected_line] {
        return Err(format!(
            "{what} must be exactly one {expected_line:?} line; got {lines:?}"
        ));
    }
    Ok(())
}

/// One launcher version and the AppImage path contract used by updates.
pub fn verify_app_run_version(text: &str, version: &str) -> R<()> {
    exactly_one(
        text,
        "export NARWHAL3D_VERSION=",
        &format!("export NARWHAL3D_VERSION={version}"),
        "AppRun version",
    )?;
    if !text.contains("${APPIMAGE:-}")
        || !text.contains("export NARWHAL3D_PACKAGE_PATH=\"$APPIMAGE\"")
    {
        return Err("AppRun does not pass the current AppImage path to the updater".into());
    }
    Ok(())
}
pub fn verify_desktop_version(text: &str, version: &str) -> R<()> {
    exactly_one(
        text,
        "X-AppImage-Version=",
        &format!("X-AppImage-Version={version}"),
        "AppDir desktop version",
    )
}
fn executable(path: &Path) -> bool {
    is_regular(path) && fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

pub fn verify_appdir_shape(appdir: &Path, version: &str) -> R<()> {
    let app_run = appdir.join("AppRun");
    if !executable(&app_run) {
        return Err("AppDir root AppRun is missing, symlinked, or non-executable".into());
    }
    let text = fs::read_to_string(&app_run).map_err(|e| e.to_string())?;
    if !text.contains("NARWHAL3D_APPIMAGE=1") || !text.contains("usr/lib/narwhal3d/narwhal3d.sh") {
        return Err(
            "AppRun does not identify AppImage mode and launch the internal application".into(),
        );
    }
    verify_app_run_version(&text, version)?;
    let desktop = appdir.join("narwhal3d.desktop");
    if !is_regular(&desktop) {
        return Err("AppDir root narwhal3d.desktop is missing or symlinked".into());
    }
    let desktop_text = fs::read_to_string(&desktop).map_err(|e| e.to_string())?;
    for required in [
        "Name=Narwhal 3D",
        "Exec=AppRun %F",
        "Icon=narwhal3d",
        "Type=Application",
    ] {
        if !desktop_text.contains(required) {
            return Err(format!("AppDir desktop entry lacks {required:?}"));
        }
    }
    verify_desktop_version(&desktop_text, version)?;
    if !is_regular(&appdir.join("narwhal3d.png")) {
        return Err("AppDir root icon is missing or symlinked".into());
    }
    let dir_icon = appdir.join(".DirIcon");
    if !dir_icon.is_symlink()
        || fs::read_link(&dir_icon).ok().as_deref() != Some(Path::new("narwhal3d.png"))
    {
        return Err("AppDir .DirIcon must be a relative link to narwhal3d.png".into());
    }
    let package = appdir.join(APP_ROOT_RELATIVE).join("narwhal3d");
    if !package.is_dir() || package.is_symlink() {
        return Err("internal narwhal3d application package is missing or symlinked".into());
    }
    Ok(())
}

pub fn required_paths() -> BTreeSet<&'static str> {
    REQUIRED_NOTICE_PATHS
        .iter()
        .chain(REQUIRED_PAYLOAD_PATHS.iter())
        .copied()
        .collect()
}

/// Regular project notices and the complete mandatory license set.
pub fn verify_notice_payload(actual: &BTreeMap<String, Value>) -> R<()> {
    let mut notices = REQUIRED_NOTICE_PATHS.to_vec();
    notices.sort_unstable();
    for path in notices {
        let kind = if path.ends_with("/licenses") {
            "directory"
        } else {
            "file"
        };
        if actual.get(path).map(|e| &e["type"]) != Some(&json!(kind)) {
            return Err(format!(
                "required notice path is missing or not a regular {kind}: {path}"
            ));
        }
    }
    Ok(())
}

fn file_record_matches(record: &Value, path: &Path) -> R<bool> {
    Ok(record.is_object()
        && is_regular(path)
        && record["size"] == json!(fs::metadata(path).map_err(|e| e.to_string())?.len())
        && record["sha256"] == json!(sha256_file(path)?))
}

pub fn pure_core_parse_identity() -> Value {
    pure_gate::metadata()["PURE_CORE_PARSE_IDENTITY"].clone()
}

/// Bind the exact native manifest records to regular packaged files.
pub fn verify_native_manifest(appdir: &Path, native: &Value) -> R<()> {
    let mut expected: BTreeSet<&str> = NATIVE_COMPONENTS.into_iter().collect();
    expected.extend(["required_glibc", "document-observer"]);
    let Some(records) = native.as_object() else {
        return Err("release manifest lacks the exact native component set".into());
    };
    if records.keys().map(String::as_str).collect::<BTreeSet<_>>() != expected {
        return Err("release manifest lacks the exact native component set".into());
    }
    let app_root = appdir.join(APP_ROOT_RELATIVE);
    let runtime_native = app_root.join(NATIVE_COMPONENT_RELATIVE);
    let packaged = app_root.join("narwhal3d/native");
    for name in NATIVE_COMPONENTS {
        if !file_record_matches(&records[name], &runtime_native.join(name))? {
            return Err(format!("invalid native component manifest record: {name}"));
        }
    }
    for name in PACKAGED_ACCELERATORS {
        if !file_record_matches(&records[name], &packaged.join(name))? {
            return Err(format!("invalid adjacent packaged accelerator: {name}"));
        }
    }
    let observer = &records["document-observer"];
    let directory = packaged.join("document-observer");
    let library = directory.join("_narwhal_document_observer.so");
    if !observer.is_object()
        || !is_regular(&library)
        || !is_regular(&directory.join("build.json"))
        || observer["sha256"] != json!(sha256_file(&library)?)
    {
        return Err("invalid packaged document observer record".into());
    }
    // Linux defaults to compact NWWIT01; a source-free package must carry a
    // binary-bound compact proof or the installed app refuses to start.
    crate::windows_assemble::verify_compact_package(
        &app_root,
        &packaged.join("libnarwhal_application_core.so"),
    )?;
    for (name, _, abi) in NATIVE_LIBRARY_ABIS {
        if records[name]["abi"] != json!(abi) {
            return Err(format!("native manifest has the wrong {name} ABI"));
        }
    }
    let parser = &records["libnarwhal_pure_core.so"];
    if pure_core_parse_identity()
        .as_object()
        .into_iter()
        .flatten()
        .any(|(k, v)| parser.get(k) != Some(v))
    {
        return Err("native manifest lacks pure-core parser ABI/export evidence".into());
    }
    let application = &records["libnarwhal_application_core.so"];
    if application["history_abi"] != json!(APPLICATION_CORE_HISTORY_ABI)
        || application["exports"] != json!(APPLICATION_CORE_EXPORTS.to_vec())
    {
        return Err("native manifest lacks application-core history ABI/export evidence".into());
    }
    if records["narwhal-welcome"]["launch_contract"] != json!(1) {
        return Err("release manifest lacks native welcome launch-contract evidence".into());
    }
    Ok(())
}

/// UI source/ABI evidence, after `verify_native_manifest` binds both copies.
pub fn verify_ui_core_manifest(native: &Value, source_root: &Path) -> R<()> {
    let record = &native["libnarwhal_ui_core.so"];
    if ui_core_identity()
        .iter()
        .any(|(k, v)| record.get(k) != Some(v))
    {
        return Err(
            "native manifest lacks ui-core editor/popup ABI/State88/export evidence".into(),
        );
    }
    let expected = source_inventory(source_root, "ui_core")?;
    if record["source_inputs"] != json!(expected) {
        return Err("ui-core manifest source inputs differ".into());
    }
    Ok(())
}

pub fn verify_geometry_core_manifest(native: &Value, source_root: &Path, host: &dyn Host) -> R<()> {
    let record = native
        .get("libnarwhal_geometry_core.so")
        .cloned()
        .unwrap_or_else(|| json!({}));
    host.geometry(json!({"action": "verify_manifest",
        "geometry_root": source_root.to_string_lossy(), "record": record}))
        .map(|_| ())
}

fn adjacent(app_root: &Path, name: &str) -> PathBuf {
    app_root.join("narwhal3d/native").join(name)
}

/// Execute ABI/export probes against the actual loader slots in the package.
pub fn verify_native_library_abis(
    app_root: &Path,
    python: &Path,
    env: &Env,
    host: &dyn Host,
) -> R<()> {
    let pure = adjacent(app_root, "libnarwhal_pure_core.so");
    for name in PURE_CORE_PROBES {
        host.pure_probe(name, &pure, Some(env))?;
    }
    let native_dir = app_root.join(NATIVE_COMPONENT_RELATIVE);
    let application = adjacent(app_root, "libnarwhal_application_core.so");
    let exports = strings(&APPLICATION_CORE_EXPORTS);
    let mut specs: Vec<(String, PathBuf, String, Vec<String>)> = NATIVE_LIBRARY_ABIS
        .iter()
        .map(|(name, symbol, _)| {
            let path = if PACKAGED_ACCELERATORS.contains(name) {
                adjacent(app_root, name)
            } else {
                native_dir.join(name)
            };
            let required = if *name == "libnarwhal_application_core.so" {
                exports.clone()
            } else {
                Vec::new()
            };
            (name.to_string(), path, symbol.to_string(), required)
        })
        .collect();
    let mut expected: Map<String, Value> = NATIVE_LIBRARY_ABIS
        .iter()
        .map(|(n, _, abi)| (n.to_string(), json!(abi)))
        .collect();
    for (name, symbol) in [
        ("application_core_history", "narwhal_history_abi"),
        ("application_core_load_jobs", "narwhal_load_jobs_abi"),
        ("application_core_save_jobs", "narwhal_save_jobs_abi"),
        ("application_core_runtime_hash", "narwhal_runtime_hash_abi"),
        (
            "application_core_clipboard_envelope",
            "narwhal_clipboard_envelope_abi",
        ),
    ] {
        specs.push((
            name.into(),
            application.clone(),
            symbol.into(),
            exports.clone(),
        ));
        let abi = match symbol {
            "narwhal_save_jobs_abi" => APPLICATION_CORE_SAVE_JOBS_ABI,
            _ => 1,
        };
        expected.insert(name.into(), json!(abi));
    }
    let actual = host
        .abi_probe(&specs, env)
        .map_err(|e| format!("cannot load packaged native accelerators: {e}"))?;
    let expected = Value::Object(expected);
    if actual != expected {
        return Err(format!(
            "packaged native accelerator ABIs: expected {expected}, got {actual}"
        ));
    }
    host.geometry(json!({"action": "probe",
        "library": adjacent(app_root, "libnarwhal_geometry_core.so").to_string_lossy(),
        "python": python.to_string_lossy(), "probe_root": app_root.to_string_lossy(),
        "environment": env}))?;
    probe_command_session(&application, app_root, python, env, host)?;
    Ok(())
}

/// A real Point session in the packaged application core (not just dlsym).
pub fn probe_command_session(
    library: &Path,
    root: &Path,
    python: &Path,
    env: &Env,
    host: &dyn Host,
) -> R<String> {
    let mut env = env.clone();
    let library = library
        .canonicalize()
        .unwrap_or_else(|_| library.to_path_buf());
    env.insert(
        "NARWHAL_APPLICATION_CORE".into(),
        library.to_string_lossy().into_owned(),
    );
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let args = vec![
        python.to_string_lossy().into_owned(),
        "-I".into(),
        "-B".into(),
        "-c".into(),
        COMMAND_SESSION_PROBE.into(),
        root.to_string_lossy().into_owned(),
    ];
    let out = run_checked(host, &args, None, Some(&env), 60)
        .map_err(|e| format!("command-session admission failed: {e}"))?;
    let actual = out.stdout.trim().to_owned();
    if actual != COMMAND_SESSION_EXPECTED {
        return Err(format!("command-session admission differs: {actual:?}"));
    }
    Ok(actual)
}

/// The supervised memory-limit protocol native Open relies on.
pub fn probe_supervisor_memory(supervisor: &Path, host: &dyn Host) -> R<Value> {
    let args = vec![
        supervisor.to_string_lossy().into_owned(),
        "--timeout-ms".into(),
        "5000".into(),
        "--max-output".into(),
        "4096".into(),
        "--memory-mib".into(),
        "64".into(),
        "--".into(),
        "/bin/true".into(),
    ];
    let packet: Value = run_checked(host, &args, None, None, 15)
        .and_then(|o| serde_json::from_str(&o.stdout).map_err(|e| e.to_string()))
        .map_err(|e| format!("converter supervisor lacks enforced memory-limit support: {e}"))?;
    if !packet.is_object()
        || packet["returncode"] != json!(0)
        || packet["timed_out"] != json!(false)
        || packet.get("error") != Some(&Value::Null)
    {
        return Err(format!(
            "converter supervisor memory probe failed: {packet}"
        ));
    }
    Ok(packet)
}

/// The bundled CPython must import the exact locked wheels.
pub fn probe_dependencies(
    python: &Path,
    cwd: Option<&Path>,
    env: Option<&Env>,
    host: &dyn Host,
) -> R<()> {
    let args = vec![
        python.to_string_lossy().into_owned(),
        "-I".into(),
        "-c".into(),
        DEPENDENCY_PROBE.into(),
    ];
    let out = run_checked(host, &args, cwd, env, 60)
        .map_err(|e| format!("bundled dependency import probe failed: {e}"))?;
    let result: Value = out
        .stdout
        .trim()
        .lines()
        .last()
        .and_then(|l| serde_json::from_str(l).ok())
        .ok_or_else(|| format!("dependency probe returned invalid output: {:?}", out.stdout))?;
    let mut expected = json!({"python": [3, 13]});
    for (name, version) in DISTRIBUTIONS {
        expected[name] = json!(version);
    }
    if result != expected {
        return Err(format!(
            "dependency identity mismatch: expected {expected}, got {result}"
        ));
    }
    Ok(())
}

/// `--version` first line of an executable.
pub fn version_of(
    path: &Path,
    host: &dyn Host,
    env: Option<&Env>,
    cwd: Option<&Path>,
) -> R<String> {
    run_checked(
        host,
        &[path.to_string_lossy().into_owned(), "--version".into()],
        cwd,
        env,
        30,
    )
    .map(|o| o.stdout)
}

pub fn document_core_round_trip(document_core: &Path, host: &dyn Host) -> R<()> {
    let scratch = Scratch::new(&std::env::temp_dir(), "narwhal-document-core-release-")?;
    let root = &scratch.0;
    let staging = root.join("staging");
    fs::create_dir(&staging).map_err(|e| e.to_string())?;
    fs::write(staging.join("manifest.json"), "{}\n").map_err(|e| e.to_string())?;
    fs::write(staging.join("document.3dm"), b"release-probe").map_err(|e| e.to_string())?;
    let packed = root.join("probe.narwhal").to_string_lossy().into_owned();
    let unpacked = root.join("unpacked");
    let exe = document_core.to_string_lossy().into_owned();
    let mut inspect = String::new();
    for arguments in [
        vec![
            "pack".to_string(),
            staging.to_string_lossy().into_owned(),
            packed.clone(),
        ],
        vec!["inspect".to_string(), packed.clone()],
        vec![
            "unpack".to_string(),
            packed.clone(),
            unpacked.to_string_lossy().into_owned(),
        ],
    ] {
        let mut args = vec![exe.clone()];
        args.extend(arguments.iter().cloned());
        let out = run_checked(host, &args, None, None, 30).map_err(|e| {
            format!(
                "packaged Narwhal document core failed {}: {e}",
                arguments[0]
            )
        })?;
        if arguments[0] == "inspect" {
            inspect = out.stdout;
        }
    }
    if fs::read_to_string(unpacked.join("manifest.json"))
        .ok()
        .as_deref()
        != Some("{}\n")
        || fs::read(unpacked.join("document.3dm")).ok().as_deref() != Some(&b"release-probe"[..])
        || !inspect.contains("document.3dm")
    {
        return Err("packaged Narwhal document core failed its round trip".into());
    }
    Ok(())
}

/// Names of the global or weak functions an x86-64 ELF executable or library defines and
/// exports: what `dlsym` can find. Imports, and names that only occur as text, do not count.
pub fn exported_functions(path: &Path) -> R<BTreeSet<String>> {
    let bad = |what: &str| format!("{}: {what}", path.display());
    let file = fs::File::open(path).map_err(|e| bad(&e.to_string()))?;
    let size = file.metadata().map_err(|e| bad(&e.to_string()))?.len();
    // Only the parts needed: the runtime is hundreds of megabytes.
    let part = |offset: u64, len: u64| -> R<Vec<u8>> {
        if offset.checked_add(len).is_none_or(|end| end > size) {
            return Err(bad("truncated ELF"));
        }
        let mut bytes = vec![0; usize::try_from(len).map_err(|e| bad(&e.to_string()))?];
        file.read_exact_at(&mut bytes, offset)
            .map_err(|e| bad(&e.to_string()))?;
        Ok(bytes)
    };
    let header = part(0, 64)?;
    // ELF magic, 64-bit, little-endian; ET_EXEC or ET_DYN; EM_X86_64.
    if !header.starts_with(b"\x7fELF\x02\x01")
        || !matches!(u16_at(&header, 16)?, 2 | 3)
        || u16_at(&header, 18)? != 62
    {
        return Err(bad("not an x86-64 ELF executable or library"));
    }
    let count = u64::from(u16_at(&header, 60)?);
    if u16_at(&header, 58)? != 64 {
        return Err(bad("no ELF section table"));
    }
    let table = part(u64_at(&header, 40)?, count * 64)?;
    let sections: Vec<&[u8]> = table.chunks_exact(64).collect();
    let content = |section: &[u8]| part(u64_at(section, 24)?, u64_at(section, 32)?);
    let dynamic = sections
        .iter()
        .find(|s| u32_at(s, 4) == Ok(11)) // SHT_DYNSYM
        .ok_or_else(|| bad("no dynamic symbol table"))?;
    let names = sections
        .get(u32_at(dynamic, 40)? as usize)
        .ok_or_else(|| bad("no dynamic symbol names"))?;
    let (symbols, names) = (content(dynamic)?, content(names)?);
    let mut exported = BTreeSet::new();
    for symbol in symbols.chunks_exact(24) {
        let defined = u16_at(symbol, 6)? != 0;
        let function = symbol[4] & 15 == 2;
        let global_or_weak = matches!(symbol[4] >> 4, 1 | 2);
        let visible = matches!(symbol[5] & 3, 0 | 3);
        if defined && function && global_or_weak && visible {
            let name = names
                .get(u32_at(symbol, 0)? as usize..)
                .and_then(|tail| tail.split(|b| *b == 0).next())
                .ok_or_else(|| bad("dynamic symbol name outside the file"))?;
            exported.insert(String::from_utf8_lossy(name).into_owned());
        }
    }
    Ok(exported)
}

/// The runtime file itself exports every entry point the app resolves by name.
pub fn verify_runtime_exports(blender: &Path) -> R<()> {
    let exported = exported_functions(blender)?;
    let missing: Vec<&str> = REQUIRED_RUNTIME_EXPORTS
        .into_iter()
        .filter(|name| !exported.contains(*name))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "packaged runtime does not export {}",
            missing.join(", ")
        ));
    }
    Ok(())
}

/// Start the packaged runtime and ask that process which host-core ABI it has.
///
/// `nh_scene_publish_mesh` checks its result record's version, then its size, before anything
/// else, so an empty record of the runtime's own version is malformed and any other version is
/// a mismatch.
pub fn probe_host_core_abi(blender: &Path, library_path: &str, host: &dyn Host) -> R<()> {
    let script = format!(
        "import ctypes as c\n\
         f = c.CDLL(None).nh_scene_publish_mesh\n\
         f.argtypes, f.restype = [c.c_void_p, c.c_void_p], c.c_int32\n\
         call = lambda version: f(None, c.byref((c.c_uint32 * 1024)(version, 0)))\n\
         print('\\n{HOST_CORE_PROBE_TAG}', call({HOST_CORE_ABI}), call({}), flush=True)\n",
        HOST_CORE_ABI + 1
    );
    let home = Scratch::new(&std::env::temp_dir(), "narwhal3d-host-core-probe-")?;
    let home_path = home.0.to_string_lossy().into_owned();
    // Only these variables, so the system environment that Python is told to read (which stops
    // it writing bytecode into the package) holds nothing of the caller's.
    let env: Env = [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", &home_path),
        ("BLENDER_USER_RESOURCES", &home_path),
        ("LD_LIBRARY_PATH", library_path),
        ("PYTHONDONTWRITEBYTECODE", "1"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .collect();
    let mut args = vec![blender.to_string_lossy().into_owned()];
    args.extend(strings(&[
        "-b",
        "--factory-startup",
        "--python-use-system-env",
        "--python-exit-code",
        "1",
        "--python-expr",
        &script,
    ]));
    let out = run_checked(host, &args, None, Some(&env), 180)
        .map_err(|e| format!("packaged runtime host-core probe failed: {e}"))?;
    let reports: Vec<&str> = out
        .stdout
        .lines()
        .filter_map(|line| line.strip_prefix(HOST_CORE_PROBE_TAG))
        .collect();
    let expected = format!(" {HOST_CORE_MALFORMED} {HOST_CORE_VERSION_MISMATCH}");
    if reports != [expected.as_str()] {
        return Err(format!(
            "packaged runtime does not have host-core ABI {HOST_CORE_ABI}: \
             nh_scene_publish_mesh reported {reports:?}"
        ));
    }
    Ok(())
}

pub fn verify_executables_and_imports(appdir: &Path, host: &dyn Host) -> R<()> {
    let app_root = appdir.join(APP_ROOT_RELATIVE);
    let runtime = app_root.join(RUNTIME_RELATIVE);
    let blender = runtime.join("blender");
    let python = runtime.join("5.2/python/bin/python3.13");
    let native = app_root.join(NATIVE_COMPONENT_RELATIVE);
    for library in [
        native.join("libnarwhal_cdr_core.so"),
        adjacent(&app_root, "libnarwhal_geometry_core.so"),
        adjacent(&app_root, "libnarwhal_platform_core.so"),
        adjacent(&app_root, "libnarwhal_pure_core.so"),
        adjacent(&app_root, "libnarwhal_selection_core.so"),
    ] {
        if !is_regular(&library) {
            return Err(format!(
                "native library missing or symlinked: {}",
                library.display()
            ));
        }
    }
    let supervisor = native.join("narwhal-converter-supervisor");
    let multiversion = native.join("narwhal-cdr-multiversion");
    let document_core = native.join("narwhal-document-core");
    let welcome = native.join("narwhal-welcome");
    for (path, description) in [
        (app_root.join("narwhal3d.sh"), "launcher"),
        (blender.clone(), "Blender"),
        (python.clone(), "bundled Python"),
        (supervisor.clone(), "native converter supervisor"),
        (multiversion.clone(), "bundled multi-version CDR reader"),
        (document_core.clone(), "bundled Narwhal document core"),
        (welcome.clone(), "native welcome window"),
    ] {
        if !executable(&path) {
            return Err(format!(
                "{description} is missing, symlinked, or non-executable: {}",
                path.display()
            ));
        }
    }
    verify_runtime_exports(&blender)?;
    let welcome_data = fs::read(&welcome).map_err(|e| e.to_string())?;
    if !WELCOME_MARKERS
        .iter()
        .all(|m| shared::contains(&welcome_data, m))
    {
        return Err("native welcome executable lacks its launch/request contract".into());
    }
    probe_supervisor_memory(&supervisor, host).map_err(|e| format!("packaged {e}"))?;
    let occt = runtime.join(OCCT_LIB_RELATIVE);
    if !occt.is_dir() || occt.is_symlink() {
        return Err(format!(
            "bundled OCCT library directory is missing or symlinked: {}",
            occt.display()
        ));
    }
    let mut env = os_env();
    env.insert("PYTHONDONTWRITEBYTECODE".into(), "1".into());
    env.insert(
        "LD_LIBRARY_PATH".into(),
        occt.to_string_lossy().into_owned(),
    );
    let banner = version_of(&blender, host, Some(&env), Some(&app_root))
        .map_err(|e| format!("cannot execute bundled Blender: {e}"))?;
    let first = banner.lines().next().unwrap_or("").to_owned();
    if !first.starts_with("Narwhal 3D 5.2.2") {
        return Err(format!(
            "unexpected native Narwhal runtime identity: {first:?}"
        ));
    }
    let marker = read_json_object(
        &runtime.join(".narwhal3d-native-runtime.json"),
        "native runtime provenance marker",
    )?;
    if marker.get("version_first_line") != Some(&json!(first)) {
        return Err("executed native version banner differs from provenance".into());
    }
    probe_host_core_abi(&blender, &occt.to_string_lossy(), host)?;
    // A2: the native modeling host the welcome supervisor starts, with its exact
    // geometry core and OCCT resolved through link-time RUNPATH only.
    crate::linux_native_host::verify(&app_root.join(crate::linux_native_host::HOST_ROOT_RELATIVE))
        .map_err(|e| format!("packaged native host: {e}"))?;
    verify_native_library_abis(&app_root, &python, &env, host)?;
    host.ui_core_probe(&adjacent(&app_root, "libnarwhal_ui_core.so"), Some(&env))?;
    let protocol = version_of(&multiversion, host, None, None)
        .map_err(|e| format!("cannot execute packaged multi-version CDR reader: {e}"))?;
    if protocol.trim() != CDR_MULTIVERSION_PROTOCOL {
        return Err("packaged multi-version CDR reader has the wrong protocol".into());
    }
    let protocol = version_of(&document_core, host, None, None)
        .map_err(|e| format!("cannot execute packaged Narwhal document core: {e}"))?;
    if protocol.trim() != DOCUMENT_CORE_PROTOCOL {
        return Err("packaged Narwhal document core has the wrong protocol".into());
    }
    document_core_round_trip(&document_core, host)?;
    probe_dependencies(&python, Some(&app_root), Some(&env), host)
}

/// The packaged exact-save helper matches its record and speaks ONBREP.
pub fn verify_exact_save_helper(appdir: &Path, record: &Value, host: &dyn Host) -> R<()> {
    let helper = appdir.join(EXACT_SAVE_HELPER);
    let license = appdir.join(EXACT_SAVE_LICENSE);
    if !record.is_object()
        || !executable(&helper)
        || !is_regular(&license)
        || record["size"] != json!(fs::metadata(&helper).map_err(|e| e.to_string())?.len())
        || record["sha256"] != json!(sha256_file(&helper)?)
        || record["license_sha256"] != json!(sha256_file(&license)?)
    {
        return Err("invalid packaged exact-save helper record".into());
    }
    let answer = version_of(&helper, host, None, None)
        .map_err(|e| format!("packaged exact-save helper does not run: {e}"))?
        .trim()
        .to_owned();
    if answer != EXACT_SAVE_PROTOCOL && !answer.starts_with(&format!("{EXACT_SAVE_PROTOCOL} ")) {
        return Err(format!(
            "packaged exact-save helper protocol is wrong: {answer:?}"
        ));
    }
    if record["protocol"] != json!(answer) {
        return Err("packaged exact-save helper protocol differs from its record".into());
    }
    Ok(())
}

/// Manifest/inventory/notice checks that need no execution.
pub fn verify_appdir_static(
    appdir: &Path,
    expected: &Expected,
    host: &dyn Host,
) -> R<Map<String, Value>> {
    if !appdir.is_dir() || appdir.is_symlink() {
        return Err(format!(
            "AppDir must be a real directory: {}",
            appdir.display()
        ));
    }
    verify_appdir_shape(appdir, expected.version)?;
    let manifest_path = appdir.join(MANIFEST_RELATIVE);
    if !is_regular(&manifest_path) {
        return Err("release manifest is missing or is a symlink".into());
    }
    let manifest = read_json_object(&manifest_path, "release manifest")?;
    verify_identity(&manifest, expected)?;
    let native = manifest
        .get("native_components")
        .cloned()
        .unwrap_or(Value::Null);
    verify_native_manifest(appdir, &native)?;
    verify_ui_core_manifest(&native, expected.source_root)?;
    verify_geometry_core_manifest(&native, expected.source_root, host)?;
    if native["required_glibc"].is_null() {
        return Err("release manifest lacks native component provenance".into());
    }
    if native["narwhal-converter-supervisor"]["memory_limit_probe_mib"] != json!(64) {
        return Err("release manifest lacks converter-supervisor memory-limit evidence".into());
    }
    let expected_inventory = expected_inventory(&manifest)?;
    let actual = actual_inventory(appdir)?;
    let missing: Vec<&str> = required_paths()
        .into_iter()
        .filter(|p| !actual.contains_key(*p))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "required AppDir paths are missing: {}",
            missing.join(", ")
        ));
    }
    verify_notice_payload(&actual)?;
    let expected_keys: BTreeSet<&String> = expected_inventory.keys().collect();
    let actual_keys: BTreeSet<&String> = actual.keys().collect();
    if expected_keys != actual_keys {
        let missing: Vec<_> = expected_keys.difference(&actual_keys).collect();
        let extra: Vec<_> = actual_keys.difference(&expected_keys).collect();
        return Err(format!(
            "inventory path mismatch; missing={missing:?}, extra={extra:?}"
        ));
    }
    for (path, entry) in &expected_inventory {
        if entry != &actual[path] {
            return Err(format!("inventory metadata/hash mismatch: {path}"));
        }
    }
    Ok(manifest)
}

pub fn verify_appdir(appdir: &Path, expected: &Expected, host: &dyn Host) -> R<()> {
    let manifest = verify_appdir_static(appdir, expected, host)?;
    let identity = verify_identity(&manifest, expected)?;
    verify_lock_and_markers(appdir, &identity, host)?;
    verify_executables_and_imports(appdir, host)?;
    let app_root = appdir.join(APP_ROOT_RELATIVE);
    let libraries =
        crate::runtime_libs::verify_dir(&app_root, &app_root.join(BUNDLED_LIB_RELATIVE))?;
    if manifest.get("runtime_libraries") != Some(&libraries) {
        return Err("packaged runtime libraries differ from the release manifest".into());
    }
    verify_bundle_self_contained(&app_root)?;
    verify_exact_save_helper(
        appdir,
        manifest.get("exact_save_helper").unwrap_or(&Value::Null),
        host,
    )?;
    // Rust owns PDF dependency/source/license admission; this is package transport.
    let pdf = host.pdf(json!({"action": "verify",
        "root": expected.source_root.to_string_lossy(),
        "directory": app_root.join(NATIVE_COMPONENT_RELATIVE).to_string_lossy(),
        "lock": app_root.join("packaging/linux-pdf.lock.json").to_string_lossy()}))?;
    if manifest.get("pdf_renderer") != Some(&pdf) {
        return Err("PDF renderer source/ELF/license record differs".into());
    }
    Ok(())
}

pub fn verify_appimage_checksum(appimage: &Path) -> R<()> {
    let sidecar = PathBuf::from(format!("{}.sha256", appimage.display()));
    if !is_regular(&sidecar) {
        return Err(format!(
            "AppImage checksum sidecar is missing: {}",
            sidecar.display()
        ));
    }
    let text = fs::read(&sidecar).map_err(|e| e.to_string())?;
    if !text.is_ascii() {
        return Err("AppImage checksum sidecar has an invalid format or filename".into());
    }
    let text = String::from_utf8(text).unwrap();
    let fields: Vec<&str> = text.split_whitespace().collect();
    let name = appimage.file_name().unwrap_or_default().to_string_lossy();
    if fields.len() != 2 || fields[1] != name || !sha256_hex(&json!(fields[0])) {
        return Err("AppImage checksum sidecar has an invalid format or filename".into());
    }
    let actual = sha256_file(appimage)?;
    if fields[0] != actual {
        return Err(format!(
            "AppImage SHA-256 mismatch: expected {}, got {actual}",
            fields[0]
        ));
    }
    Ok(())
}

/// Extract an AppImage through its runtime without requiring FUSE.
pub fn extract_appimage(appimage: &Path, destination: &Path, host: &dyn Host) -> R<PathBuf> {
    if !executable(appimage) {
        return Err(format!(
            "AppImage is missing, symlinked, or non-executable: {}",
            appimage.display()
        ));
    }
    let mut env = os_env();
    env.insert("APPIMAGE_EXTRACT_AND_RUN".into(), "1".into());
    env.insert("LC_ALL".into(), "C".into());
    env.insert("TZ".into(), "UTC".into());
    run_checked(
        host,
        &[
            appimage.to_string_lossy().into_owned(),
            "--appimage-extract".into(),
        ],
        Some(destination),
        Some(&env),
        180,
    )
    .map_err(|e| format!("AppImage extraction failed: {e}"))?;
    let extracted = destination.join("squashfs-root");
    if !extracted.is_dir() || extracted.is_symlink() {
        return Err("AppImage extraction did not create squashfs-root".into());
    }
    Ok(extracted)
}

pub fn verify_release(release: &Path, expected: &Expected, host: &dyn Host) -> R<()> {
    let name = release.file_name().unwrap_or_default().to_string_lossy();
    if release.is_dir() && !release.is_symlink() {
        let expected_name = format!("Narwhal_3D-{}-x86_64.AppDir", expected.version);
        if name != expected_name {
            return Err(format!(
                "unexpected AppDir filename: expected {expected_name}, got {name}"
            ));
        }
        return verify_appdir(release, expected, host);
    }
    let expected_name = format!("Narwhal_3D-{}-x86_64.AppImage", expected.version);
    if name != expected_name {
        return Err(format!(
            "unexpected AppImage filename: expected {expected_name}, got {name}"
        ));
    }
    verify_appimage_checksum(release)?;
    let scratch = Scratch::new(&std::env::temp_dir(), "narwhal3d-appimage-verify-")?;
    let extracted = extract_appimage(release, &scratch.0, host)?;
    verify_appdir(&extracted, expected, host)
}

fn refuses<T>(result: R<T>, message: &str) -> R<()> {
    match result {
        Err(_) => Ok(()),
        Ok(_) => Err(message.into()),
    }
}

/// Pure local checks of the verifier contract (no package required).
pub fn self_check() -> R<()> {
    for preview in ["0.4.0", "0.4.9-alpha.1"] {
        validate_preview_version(preview)?;
    }
    for forbidden in ["0.3.9", "0.5.0", "1.0.0"] {
        refuses(
            validate_preview_version(forbidden),
            &format!("self-check accepted release outside 0.4.x: {forbidden}"),
        )?;
    }
    if glibc_versions("GLIBC_2.35 GLIBC_2.43").into_iter().max() != Some((2, 43))
        || MAX_HOST_GLIBC != (2, 35)
    {
        return Err("self-check lost the Ubuntu 22.04 host-glibc gate".into());
    }
    let tail =
        "if [ -n \"${APPIMAGE:-}\" ]; then\nexport NARWHAL3D_PACKAGE_PATH=\"$APPIMAGE\"\nfi\n";
    verify_app_run_version(
        &format!("#!/bin/sh\nexport NARWHAL3D_VERSION=0.1.0\n{tail}"),
        "0.1.0",
    )?;
    for mutated in [
        format!("#!/bin/sh\n{tail}"),
        format!("#!/bin/sh\nexport NARWHAL3D_VERSION=0.1.1\n{tail}"),
        "#!/bin/sh\nexport NARWHAL3D_VERSION=0.1.0\nexport NARWHAL3D_VERSION=0.1.0\n".into(),
    ] {
        refuses(
            verify_app_run_version(&mutated, "0.1.0"),
            "self-check accepted an unsafe or mismatched AppRun",
        )?;
    }
    verify_desktop_version("[Desktop Entry]\nX-AppImage-Version=0.1.0\n", "0.1.0")?;
    for mutated in [
        "[Desktop Entry]\n",
        "[Desktop Entry]\nX-AppImage-Version=0.1.1\n",
        "[Desktop Entry]\nX-AppImage-Version=0.1.0\nX-AppImage-Version=0.1.0\n",
    ] {
        refuses(
            verify_desktop_version(mutated, "0.1.0"),
            "self-check accepted mutated AppImage desktop version",
        )?;
    }
    for unsafe_path in ["../escape", "/absolute", "vendor/private", "dir\\child"] {
        refuses(
            checked_relative(unsafe_path),
            &format!("self-check accepted unsafe path: {unsafe_path:?}"),
        )?;
    }
    for included in ["cdr_reader.py", "cdr_writer.py"] {
        if is_excluded_app_payload(&format!("{APP_ROOT_RELATIVE}/narwhal3d/{included}")) {
            return Err(format!(
                "self-check still excludes public CDR source: {included}"
            ));
        }
    }
    if is_excluded_app_payload(EXACT_SAVE_HELPER) {
        return Err("self-check rejected the packaged exact-save helper".into());
    }
    for excluded in [
        EXCLUDED_APP_FILES[0].to_owned(),
        format!("{EXCLUDED_APP_TREE}/helper"),
    ] {
        if !is_excluded_app_payload(&excluded) {
            return Err(format!(
                "self-check accepted excluded application payload: {excluded}"
            ));
        }
        refuses(
            checked_relative(&excluded),
            &format!("self-check allowed excluded manifest path: {excluded}"),
        )?;
    }
    if is_excluded_app_payload(EXCLUDED_APP_TREE) {
        return Err(
            "self-check rejected an empty kernel/bin directory rather than its payload".into(),
        );
    }
    if validate_optional_epoch(&Value::Null, "self-check epoch")?.is_some()
        || validate_optional_epoch(&json!(17), "self-check epoch")? != Some(17)
    {
        return Err("self-check changed a valid native build epoch".into());
    }
    for invalid in [json!(-1), json!(false), json!("17")] {
        refuses(
            validate_optional_epoch(&invalid, "self-check epoch"),
            &format!("self-check accepted invalid native build epoch: {invalid}"),
        )?;
    }
    let mut notices: BTreeMap<String, Value> = REQUIRED_NOTICE_PATHS
        .iter()
        .map(|p| {
            let kind = if p.ends_with("/licenses") {
                "directory"
            } else {
                "file"
            };
            (p.to_string(), json!({"type": kind}))
        })
        .collect();
    verify_notice_payload(&notices)?;
    notices.remove("usr/lib/narwhal3d/licenses/OCCT-exception-1.0.txt");
    refuses(
        verify_notice_payload(&notices),
        "self-check accepted an incomplete notice inventory",
    )?;
    if !REQUIRED_NOTICE_PATHS
        .iter()
        .all(|p| required_paths().contains(p))
        || !under(MANIFEST_RELATIVE, APP_ROOT_RELATIVE)
    {
        return Err("self-check found an incomplete required notice set".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "linux_release_tests.rs"]
mod tests;
