//! Native #215 pilot patcher. Argument is Blender's source/blender directory.
//! Compile with rustc --edition 2024; no external crates or Python required.
use std::{
    env, fs,
    path::{Path, PathBuf},
};
const SHIM: &str = include_str!("../native/host_core/host/wm_narwhal_host_core.cc");
const HEADER: &str = include_str!("../native/host_core/host/WM_narwhal_host_core.hh");
const ABI: &str = include_str!("../native/host_core/include/host_core.h");
// Scene publication (A5): display data only; exported by name from the executable.
const SCENE: &str = include_str!("../native/host_core/host/wm_narwhal_scene.cc");
// Native hooks (H1 region, H3 clipboard, R2 library attach): the Blender-specific halves.
const HOOKS: &str = include_str!("../native/host_core/host/wm_narwhal_hooks.cc");
const SYMBOLS: &str = "../creator/symbols_unix.map";
const SCENE_SYMBOLS_ANCHOR: &str = "\nlocal:\n  *;\n};";
const SCENE_SYMBOLS_EXPORT: &str = "\n  /* NARWHAL_SCENE_PUBLICATION_V1: native scene-publication entry points. */\n  nh_scene_*;\nlocal:\n  *;\n};";
// Windows-only CMake additions (not yet qualified on Windows: no MSVC configure/link of
// the patched tree has been run by this project's gates). They are emitted only when the
// patcher itself is built for Windows, so the Linux patched CMakeLists.txt -- and with it
// the Linux runtime provenance closure -- stays byte-identical.
const CMAKE_WINDOWS_ARCHIVE_ENV_ANCHOR: &str =
    "# NARWHAL_HOST_CORE_PILOT_V1: required static Rust archive, never a Python module.\n";
const CMAKE_WINDOWS_ARCHIVE_ENV: &str = "if(NOT DEFINED NARWHAL_HOST_CORE_ARCHIVE AND DEFINED ENV{NARWHAL_HOST_CORE_ARCHIVE})\n  set(NARWHAL_HOST_CORE_ARCHIVE \"$ENV{NARWHAL_HOST_CORE_ARCHIVE}\")\nendif()\n";
const CMAKE_WINDOWS_LIBS_ANCHOR: &str =
    "  target_link_libraries(bf_windowmanager PUBLIC m)\nendif()\n";
const CMAKE_WINDOWS_LIBS: &str = "  target_link_libraries(bf_windowmanager PUBLIC m)\nelseif(MSVC)\n  target_link_libraries(bf_windowmanager PUBLIC ntdll userenv ws2_32 dbghelp)\nendif()\n";
/// The CMake block for the host the patcher runs on. Non-Windows output is exactly `CMAKE`.
fn cmake_block(windows: bool) -> String {
    if !windows {
        return CMAKE.to_string();
    }
    assert_eq!(CMAKE.matches(CMAKE_WINDOWS_ARCHIVE_ENV_ANCHOR).count(), 1);
    assert_eq!(CMAKE.matches(CMAKE_WINDOWS_LIBS_ANCHOR).count(), 1);
    CMAKE
        .replacen(
            CMAKE_WINDOWS_ARCHIVE_ENV_ANCHOR,
            &format!("{CMAKE_WINDOWS_ARCHIVE_ENV_ANCHOR}{CMAKE_WINDOWS_ARCHIVE_ENV}"),
            1,
        )
        .replacen(CMAKE_WINDOWS_LIBS_ANCHOR, CMAKE_WINDOWS_LIBS, 1)
}
const CMAKE: &str = r#"
# NARWHAL_HOST_CORE_PILOT_V1: required static Rust archive, never a Python module.
if(NOT IS_ABSOLUTE "${NARWHAL_HOST_CORE_ARCHIVE}" OR
   NOT EXISTS "${NARWHAL_HOST_CORE_ARCHIVE}")
  message(FATAL_ERROR "NARWHAL_HOST_CORE_ARCHIVE must name a built host_core static archive")
endif()
find_package(Threads REQUIRED)
target_link_libraries(bf_windowmanager PUBLIC "${NARWHAL_HOST_CORE_ARCHIVE}" Threads::Threads ${CMAKE_DL_LIBS})
if(UNIX AND NOT APPLE)
  target_link_libraries(bf_windowmanager PUBLIC m)
endif()
# Blender may disable exceptions globally; only this boundary shim needs catch(...).
if(CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang")
  set_source_files_properties(intern/wm_narwhal_host_core.cc intern/wm_narwhal_scene.cc intern/wm_narwhal_hooks.cc PROPERTIES COMPILE_OPTIONS "-fexceptions")
elseif(MSVC)
  set_source_files_properties(intern/wm_narwhal_host_core.cc intern/wm_narwhal_scene.cc intern/wm_narwhal_hooks.cc PROPERTIES COMPILE_OPTIONS "/EHsc")
else()
  message(FATAL_ERROR "host_core pilot exception boundary requires a qualified compiler")
endif()
# NARWHAL_SCENE_PUBLICATION_V1: the executable links (nothing in it calls the entry points)
# and exports the scene-publication entry points by name, also listed in
# creator/symbols_unix.map, so in-process callers can reach them.
if(UNIX AND NOT APPLE)
  target_link_options(bf_windowmanager INTERFACE
    "LINKER:--undefined=nh_scene_publish_mesh"
    "LINKER:--export-dynamic-symbol=nh_scene_publish_mesh"
    "LINKER:--export-dynamic-symbol=nh_scene_set_properties"
    "LINKER:--export-dynamic-symbol=nh_scene_object_new"
    "LINKER:--export-dynamic-symbol=nh_scene_remove"
    "LINKER:--export-dynamic-symbol=nh_scene_app_collection"
    "LINKER:--export-dynamic-symbol=nh_scene_append_material"
    "LINKER:--export-dynamic-symbol=nh_scene_select"
    "LINKER:--export-dynamic-symbol=nh_scene_rna_set"
    "LINKER:--export-dynamic-symbol=nh_scene_data_new"
    "LINKER:--export-dynamic-symbol=nh_scene_data_remove"
    "LINKER:--export-dynamic-symbol=nh_scene_polylines"
    "LINKER:--export-dynamic-symbol=nh_scene_render")
elseif(WIN32)
  # The same entry points in blender.exe's export table (MSVC: the /EXPORT form of a .def
  # file), reached in-process through GetModuleHandleW(NULL) + GetProcAddress.
  target_link_options(bf_windowmanager INTERFACE
    "LINKER:/INCLUDE:nh_scene_publish_mesh"
    "LINKER:/EXPORT:nh_scene_publish_mesh"
    "LINKER:/EXPORT:nh_scene_set_properties"
    "LINKER:/EXPORT:nh_scene_object_new"
    "LINKER:/EXPORT:nh_scene_remove"
    "LINKER:/EXPORT:nh_scene_app_collection"
    "LINKER:/EXPORT:nh_scene_append_material"
    "LINKER:/EXPORT:nh_scene_select"
    "LINKER:/EXPORT:nh_scene_rna_set"
    "LINKER:/EXPORT:nh_scene_data_new"
    "LINKER:/EXPORT:nh_scene_data_remove"
    "LINKER:/EXPORT:nh_scene_polylines"
    "LINKER:/EXPORT:nh_scene_render"
    "LINKER:/EXPORT:narwhal_host_core_service_register"
    "LINKER:/EXPORT:narwhal_host_core_service_unregister"
    "LINKER:/EXPORT:narwhal_host_core_input_register"
    "LINKER:/EXPORT:narwhal_host_core_input_unregister"
    "LINKER:/EXPORT:narwhal_host_core_input_capture"
    "LINKER:/EXPORT:narwhal_host_core_input_release"
    "LINKER:/EXPORT:narwhal_host_core_clipboard_get"
    "LINKER:/EXPORT:narwhal_host_core_clipboard_set"
    "LINKER:/EXPORT:narwhal_host_core_timer_schedule"
    "LINKER:/EXPORT:narwhal_host_core_timer_cancel"
    "LINKER:/EXPORT:narwhal_host_core_redraw_request")
endif()
"#;
// Native input service: consumed events leave through the existing pie-filter
// free path, so a handled event is released exactly like a filtered one.
const INPUT_ANCHOR: &str = "      CTX_wm_window_set(C, &win);\n\n#ifdef WITH_XR_OPENXR\n      if (event->type == EVT_XR_ACTION) {";
const INPUT_CALL: &str = "WM_narwhal_host_core_input(";
fn input_hook() -> String {
    "      CTX_wm_window_set(C, &win);\n\n      if (WM_narwhal_host_core_input(C, &win, event)) {\n        BLI_remlink(&win.runtime->event_queue, event);\n        wm_event_free_last_handled(&win, event);\n        continue;\n      }\n\n#ifdef WITH_XR_OPENXR\n      if (event->type == EVT_XR_ACTION) {".into()
}
// A7 native servicing & #216 native input registration: exact host-core entry points
// exported from the executable (exact names, never a wildcard). Unix version script only.
// Shares SYMBOLS with the scene export above; the two anchors are disjoint.
const SERVICE_SYMBOLS_ANCHOR: &str =
    "global:\n  /* Essential symbols for the program to start and exit. */";
const SERVICE_EXPORTS: [&str; 11] = [
    "narwhal_host_core_service_register",
    "narwhal_host_core_service_unregister",
    "narwhal_host_core_input_register",
    "narwhal_host_core_input_unregister",
    "narwhal_host_core_input_capture",
    "narwhal_host_core_input_release",
    "narwhal_host_core_clipboard_get",
    "narwhal_host_core_clipboard_set",
    "narwhal_host_core_timer_schedule",
    "narwhal_host_core_timer_cancel",
    "narwhal_host_core_redraw_request",
];
fn symbols_export() -> String {
    let entries: String = SERVICE_EXPORTS
        .iter()
        .map(|name| format!("  {name};\n"))
        .collect();
    format!(
        "global:\n  /* NARWHAL_HOST_CORE_SERVICE_V1: native servicing and input registration. */\n{entries}  /* Essential symbols for the program to start and exit. */"
    )
}
fn edits() -> Vec<(&'static str, &'static str, String)> {
    let include = "#include \"WM_api.hh\"";
    vec![
        ("windowmanager/intern/wm_event_system.cc", include,
         format!("#include \"WM_narwhal_host_core.hh\"\n{include}")),
        ("windowmanager/intern/wm_files.cc", include,
         format!("#include \"WM_narwhal_host_core.hh\"\n{include}")),
        ("windowmanager/intern/wm_window.cc", include,
         format!("#include \"WM_narwhal_host_core.hh\"\n{include}")),
        ("windowmanager/intern/wm.cc", include,
         format!("#include \"WM_narwhal_host_core.hh\"\n{include}")),
        ("windowmanager/intern/wm_init_exit.cc", include,
         format!("#include \"WM_narwhal_host_core.hh\"\n{include}")),
        ("windowmanager/intern/wm_event_system.cc", "void wm_event_do_handlers(bContext *C)\n{",
         "void wm_event_do_handlers(bContext *C)\n{\n  WM_narwhal_host_core_tick(C);".into()),
        ("windowmanager/intern/wm_event_system.cc", INPUT_ANCHOR, input_hook()),
        ("windowmanager/intern/wm_init_exit.cc", "void WM_exit_ex(bContext *C, const bool do_python_exit, const bool do_user_exit_actions)\n{",
         "void WM_exit_ex(bContext *C, const bool do_python_exit, const bool do_user_exit_actions)\n{\n  if (!WM_narwhal_host_core_exit()) {\n    return;\n  }".into()),
        ("windowmanager/intern/wm_files.cc", "bool WM_file_read(bContext *C,\n                  const char *filepath,\n                  const bool use_scripts_autoexec_check,\n                  ReportList *reports)\n{", "bool WM_file_read(bContext *C,\n                  const char *filepath,\n                  const bool use_scripts_autoexec_check,\n                  ReportList *reports)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return false;\n  }".into()),
        ("windowmanager/intern/wm_files.cc", "void wm_homefile_read_ex(bContext *C,\n                         const wmHomeFileRead_Params *params_homefile,\n                         ReportList *reports,\n                         wmFileReadPost_Params **r_params_file_read_post)\n{", "void wm_homefile_read_ex(bContext *C,\n                         const wmHomeFileRead_Params *params_homefile,\n                         ReportList *reports,\n                         wmFileReadPost_Params **r_params_file_read_post)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/intern/wm_window.cc", "void wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{", "void wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/intern/wm_window.cc", "void wm_window_close(bContext *C, wmWindowManager *wm, wmWindow *win)\n{", "void wm_window_close(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/intern/wm.cc", "void wm_close_and_free(bContext *C, wmWindowManager *wm)\n{", "void wm_close_and_free(bContext *C, wmWindowManager *wm)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/WM_api.hh", "void WM_exit(bContext *C, int exit_code) ATTR_NORETURN;",
         "/* Host-core drain refusal may return before process termination. */\nvoid WM_exit(bContext *C, int exit_code);".into()),
        ("windowmanager/CMakeLists.txt", "  intern/wm_files.cc\n",
         "  intern/wm_files.cc\n  intern/wm_narwhal_scene.cc\n".into()),
        (SYMBOLS, SCENE_SYMBOLS_ANCHOR, SCENE_SYMBOLS_EXPORT.into()),
        ("windowmanager/CMakeLists.txt", "  intern/wm_event_system.cc\n",
         "  intern/wm_event_system.cc\n  intern/wm_narwhal_host_core.cc\n  intern/wm_narwhal_hooks.cc\n  WM_narwhal_host_core.hh\n  narwhal_host_core_abi.h\n".into()),
        ("windowmanager/CMakeLists.txt", "blender_add_lib_nolist(bf_windowmanager \"${SRC}\" \"${INC}\" \"${INC_SYS}\" \"${LIB}\")",
         format!("blender_add_lib_nolist(bf_windowmanager \"${{SRC}}\" \"${{INC}}\" \"${{INC_SYS}}\" \"${{LIB}}\")\n{}", cmake_block(cfg!(windows)))),
    ].into_iter().chain(std::iter::once((
        "windowmanager/intern/wm_init_exit.cc",
        "void WM_exit(bContext *C, const int exit_code)\n{",
        "void WM_exit(bContext *C, const int exit_code)\n{\n  if (!WM_narwhal_host_core_exit()) {\n    return;\n  }".into(),
    ))).chain(std::iter::once((SYMBOLS, SERVICE_SYMBOLS_ANCHOR, symbols_export()))).collect()
}
fn plan(root: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for (relative, old, new) in edits() {
        let path = root.join(relative);
        if !files.iter().any(|(p, _)| p == &path) {
            let meta =
                fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !meta.is_file() || meta.file_type().is_symlink() {
                return Err(format!("not a regular source: {}", path.display()));
            }
            files.push((
                path.clone(),
                fs::read_to_string(&path).map_err(|e| e.to_string())?,
            ));
        }
        let text = &mut files.iter_mut().find(|(p, _)| p == &path).unwrap().1;
        if relative == "windowmanager/WM_api.hh" {
            let declarations = text
                .lines()
                .filter(|line| {
                    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
                    compact.starts_with("voidWM_exit(")
                })
                .count();
            if declarations != 1 || !(text.contains(old) || text.contains(&new)) {
                return Err(format!(
                    "changed or ambiguous WM_exit declaration: {relative}"
                ));
            }
        }
        if relative == "windowmanager/intern/wm_init_exit.cc" && old.starts_with("void WM_exit") {
            let legacy = format!("{old}\n  WM_narwhal_host_core_exit();");
            let mut unowned = text.clone();
            // Both entrypoints legitimately call the drain hook. Strip only exact
            // owned entry blocks; any other occurrence is ambiguous or mutated.
            for (_, anchor, guarded) in edits().into_iter().filter(|(path, anchor, _)| {
                *path == "windowmanager/intern/wm_init_exit.cc"
                    && anchor.starts_with("void WM_exit")
            }) {
                if text.matches(anchor).count() != 1 {
                    return Err(format!(
                        "missing or duplicate exit anchor: {relative}: {anchor}"
                    ));
                }
                unowned = unowned.replacen(&guarded, "", 1);
                if anchor.starts_with("void WM_exit_ex(") {
                    unowned = unowned.replacen(
                        &format!("{anchor}\n  WM_narwhal_host_core_exit();"),
                        "",
                        1,
                    );
                }
            }
            if unowned.contains("WM_narwhal_host_core_exit") {
                return Err(format!("changed or ambiguous exit hook: {relative}"));
            }
            if old.starts_with("void WM_exit_ex(") && text.contains(&legacy) {
                *text = text.replacen(&legacy, &new, 1);
            }
        }
        if text.matches(&new).count() == 1 {
            // Remove the installed block before checking for duplicate anchors.
            if text.replacen(&new, "", 1).contains(old) {
                return Err(format!("duplicate anchor: {relative}"));
            }
            continue;
        }
        if text.matches(old).count() != 1
            || text.contains("WM_narwhal_host_core_tick(C);") && old.starts_with("void wm_event")
            || old == INPUT_ANCHOR && text.contains(INPUT_CALL)
        {
            return Err(format!(
                "missing, changed or ambiguous anchor: {relative}: {old}"
            ));
        }
        if new.contains("NarwhalHostCoreLifetimeGuard") {
            let body = &text[text.find(old).unwrap() + old.len()..];
            if body
                .trim_start()
                .starts_with("NarwhalHostCoreLifetimeGuard")
            {
                return Err(format!("changed lifetime guard: {relative}"));
            }
        }
        // A mutated installed export must not be stacked under a second one.
        if relative == SYMBOLS
            && old == SCENE_SYMBOLS_ANCHOR
            && text.contains("NARWHAL_SCENE_PUBLICATION_V1")
        {
            return Err(format!("changed installed symbol export: {relative}"));
        }
        // Partial/mutated installed CMake blocks must not be stacked.
        if old.starts_with("blender_add_lib") && text.contains("NARWHAL_HOST_CORE_PILOT_V1") {
            return Err(format!("changed installed CMake block: {relative}"));
        }
        *text = text.replacen(old, &new, 1);
    }
    for (relative, text) in [
        ("windowmanager/intern/wm_narwhal_host_core.cc", SHIM),
        ("windowmanager/WM_narwhal_host_core.hh", HEADER),
        ("windowmanager/narwhal_host_core_abi.h", ABI),
        ("windowmanager/intern/wm_narwhal_scene.cc", SCENE),
        ("windowmanager/intern/wm_narwhal_hooks.cc", HOOKS),
    ] {
        let path = root.join(relative);
        if let Ok(meta) = fs::symlink_metadata(&path)
            && (!meta.is_file() || meta.file_type().is_symlink())
        {
            return Err(format!("not a regular destination: {}", path.display()));
        }
        files.push((path, text.into()));
    }
    Ok(files)
}
fn apply(root: &Path, check: bool) -> Result<(), String> {
    // Validate every source anchor before changing any file.
    let files = plan(root)?;
    for (path, text) in &files {
        if fs::read_to_string(path).ok().as_deref() == Some(text) {
            continue;
        }
        if check {
            return Err(format!(
                "host_core patch missing or changed: {}",
                path.display()
            ));
        }
    }
    if !check {
        for (path, text) in files {
            if fs::read_to_string(&path).ok().as_deref() != Some(&text) {
                fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
    }
    Ok(())
}
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() || args.len() > 2 || args.len() == 2 && args[1] != "--check" {
        eprintln!("usage: apply_host_core SOURCE/source/blender [--check]");
        std::process::exit(2);
    }
    if let Err(e) = apply(Path::new(&args[0]), args.len() == 2) {
        eprintln!("host_core: {e}");
        std::process::exit(1);
    }
    println!("host_core native pilot patch: OK");
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    /// `.0` is the fixture's `source/blender`; its parent also holds `creator/`.
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let base = env::temp_dir().join(format!(
                "host-core-patcher-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let root = base.join("blender");
            fs::create_dir_all(root.join("windowmanager/intern")).unwrap();
            fs::create_dir_all(base.join("creator")).unwrap();
            let mut originals = std::collections::BTreeMap::<&str, String>::new();
            for (path, old, _) in edits() {
                originals
                    .entry(path)
                    .or_default()
                    .push_str(&format!("{old}\n"));
            }
            for (path, text) in originals {
                fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
                fs::write(root.join(path), text).unwrap();
            }
            Self(root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.parent().unwrap());
        }
    }
    #[test]
    fn windows_hook_exports_and_package_wiring() {
        let windows = cmake_block(true);
        let exports = &windows[windows.find("elseif(WIN32)").unwrap()..];
        for name in SERVICE_EXPORTS {
            assert_eq!(
                exports
                    .matches(&format!("\"LINKER:/EXPORT:{name}\""))
                    .count(),
                1,
                "{name}"
            );
        }
        let launcher = include_str!("../packaging/windows/narwhal3d_launcher.c");
        assert!(
            launcher.contains("SetEnvironmentVariableW(L\"NARWHAL_UI_CORE_LIBRARY\", ui_core)")
        );
        assert!(launcher.contains("GetFileAttributesW(ui_core)"));
        assert!(launcher.contains("narwhal_ui_core.dll"));
        let builder = include_str!("../scripts/build_windows_blender_engineering.ps1");
        assert!(builder.contains("$env:NARWHAL_HOST_CORE_ARCHIVE = $HostCoreArchiveCmake"));
        assert!(builder.contains("-DNARWHAL_HOST_CORE_ARCHIVE="));
        assert!(builder.contains("native/host_core/host/wm_narwhal_hooks.cc"));
        assert!(builder.contains("RequiredHookExports"));
        assert!(HOOKS.contains("LoadLibraryA(path)"));
        assert!(HOOKS.contains("GetProcAddress(library, narwhal_attach_symbol)"));
    }
    #[test]
    fn windows_cmake_additions_are_windows_only() {
        // Linux output must stay byte-identical to the pre-Windows block.
        assert_eq!(cmake_block(false), CMAKE);
        assert!(!cmake_block(false).contains("MSVC)\n  target_link_libraries"));
        assert!(!cmake_block(false).contains("ENV{NARWHAL_HOST_CORE_ARCHIVE}"));
        let windows = cmake_block(true);
        assert!(windows.contains(
            "elseif(MSVC)\n  target_link_libraries(bf_windowmanager PUBLIC ntdll userenv ws2_32 dbghelp)\nendif()"
        ));
        let env = windows
            .find(CMAKE_WINDOWS_ARCHIVE_ENV)
            .expect("env fallback");
        assert!(env < windows.find("if(NOT IS_ABSOLUTE").unwrap());
        assert_eq!(
            windows.len(),
            CMAKE.len() + CMAKE_WINDOWS_ARCHIVE_ENV.len() + CMAKE_WINDOWS_LIBS.len()
                - CMAKE_WINDOWS_LIBS_ANCHOR.len()
        );
    }
    #[test]
    fn service_exports_are_exact_and_reach_the_version_script() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let map = fs::read_to_string(f.0.join(SYMBOLS)).unwrap();
        for name in SERVICE_EXPORTS {
            assert_eq!(map.matches(&format!("  {name};\n")).count(), 1, "{name}");
            // Declared inside `extern "C" {` and defined with C linkage, or the
            // version script cannot name it.
            let definition = format!("extern \"C\" NARWHAL_HOST_CORE_EXPORT int32_t {name}(");
            assert_eq!(SHIM.matches(&definition).count(), 1, "{name} definition");
            let block = SHIM
                .find("extern \"C\" {\n")
                .or_else(|| SHIM.find("extern \"C\" {\r\n"))
                .expect("C declaration block");
            let declared = SHIM[block..].find(&format!("NARWHAL_HOST_CORE_EXPORT int32_t {name}("));
            assert!(
                declared.is_some_and(|d| block + d < SHIM.find(&definition).unwrap()),
                "{name}"
            );
        }
        assert!(
            !map.contains("narwhal_host_core_service_*"),
            "never a wildcard export"
        );
        assert!(
            !map.contains("narwhal_host_core_input_*"),
            "never a wildcard export"
        );
        apply(&f.0, true).unwrap();
        // A changed anchor is refused before any write.
        let g = Fixture::new();
        let path = g.0.join(SYMBOLS);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replacen("global:", "global :", 1)).unwrap();
        assert!(apply(&g.0, false).is_err());
        assert!(!g.0.join("windowmanager/WM_narwhal_host_core.hh").exists());
    }
    #[test]
    fn idempotence_and_check() {
        let f = Fixture::new();
        assert!(apply(&f.0, true).is_err());
        apply(&f.0, false).unwrap();
        let first = plan(&f.0).unwrap();
        apply(&f.0, true).unwrap();
        apply(&f.0, false).unwrap();
        assert_eq!(first, plan(&f.0).unwrap());
    }
    #[test]
    fn preserves_preclose_include_block_in_either_order() {
        let api = "#include \"WM_api.hh\"";
        let preclose = "#include \"WM_api.hh\"\n#include \"WM_narwhal_close.hh\"";
        let combined = "#include \"WM_narwhal_host_core.hh\"\n#include \"WM_api.hh\"\n#include \"WM_narwhal_close.hh\"";
        for preclose_first in [false, true] {
            let f = Fixture::new();
            let path = f.0.join("windowmanager/intern/wm_window.cc");
            if preclose_first {
                let text = fs::read_to_string(&path).unwrap();
                fs::write(&path, text.replacen(api, preclose, 1)).unwrap();
            }
            apply(&f.0, false).unwrap();
            if !preclose_first {
                let text = fs::read_to_string(&path).unwrap();
                fs::write(&path, text.replacen(api, preclose, 1)).unwrap();
            }
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains(combined));
            assert_eq!(text.matches(preclose).count(), 1);
            apply(&f.0, true).unwrap();
            apply(&f.0, false).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }
    #[test]
    fn lifetime_boundaries_are_guarded_and_preflighted() {
        for (path, function) in [
            ("windowmanager/intern/wm_files.cc", "bool WM_file_read("),
            (
                "windowmanager/intern/wm_files.cc",
                "void wm_homefile_read_ex(",
            ),
            ("windowmanager/intern/wm_window.cc", "void wm_window_free("),
            ("windowmanager/intern/wm_window.cc", "void wm_window_close("),
            ("windowmanager/intern/wm.cc", "void wm_close_and_free("),
        ] {
            let f = Fixture::new();
            apply(&f.0, false).unwrap();
            let patched = fs::read_to_string(f.0.join(path)).unwrap();
            let body = patched
                .split_once(function)
                .expect("required lifetime hook missing")
                .1;
            let body = body.split_once('{').unwrap().1.trim_start();
            assert!(body.starts_with(
                "NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {"
            ));
            let mutated = patched.replacen("if (!host_core_lifetime)", "if (false)", 1);
            fs::write(f.0.join(path), mutated).unwrap();
            assert!(apply(&f.0, true).is_err());
            assert!(apply(&f.0, false).is_err());

            let fresh = Fixture::new();
            let original = fs::read_to_string(fresh.0.join(path)).unwrap();
            fs::write(
                fresh.0.join(path),
                original.replacen(function, "changed_signature(", 1),
            )
            .unwrap();
            assert!(apply(&fresh.0, false).is_err());
            assert!(
                !fresh
                    .0
                    .join("windowmanager/WM_narwhal_host_core.hh")
                    .exists()
            );
        }
    }
    #[test]
    fn exit_refusal_guard_and_exact_legacy_migration() {
        let (relative, old, new) = edits()
            .into_iter()
            .find(|(_, old, _)| old.starts_with("void WM_exit"))
            .unwrap();
        for legacy in [false, true] {
            let f = Fixture::new();
            let path = f.0.join(relative);
            if legacy {
                let text = fs::read_to_string(&path).unwrap();
                fs::write(
                    &path,
                    text.replacen(old, &format!("{old}\n  WM_narwhal_host_core_exit();"), 1),
                )
                .unwrap();
            }
            let before = plan_fixture_bytes(&f);
            assert!(apply(&f.0, true).is_err());
            assert_eq!(before, plan_fixture_bytes(&f));
            apply(&f.0, false).unwrap();
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains(&format!(
                "{old}\n  if (!WM_narwhal_host_core_exit()) {{\n    return;\n  }}"
            )));
            assert_eq!(text.matches("WM_narwhal_host_core_exit").count(), 2);
            assert!(!text.contains("  WM_narwhal_host_core_exit();"));
            assert!(text.contains(&new));
            assert!(HEADER.contains("bool WM_narwhal_host_core_exit() noexcept;"));
            apply(&f.0, true).unwrap();
            apply(&f.0, false).unwrap();
            assert_eq!(fs::read_to_string(path).unwrap(), text);
        }
    }
    #[test]
    fn changed_and_duplicate_exit_hooks_fail_before_writes() {
        let (relative, old, new) = edits()
            .into_iter()
            .find(|(_, old, _)| old.starts_with("void WM_exit"))
            .unwrap();
        let legacy = format!("{old}\n  WM_narwhal_host_core_exit();");
        for bad in [
            new.replace(
                "if (!WM_narwhal_host_core_exit())",
                "if (WM_narwhal_host_core_exit())",
            ),
            new.replace("return;", "/* missing refusal */"),
            format!("{new}\n  WM_narwhal_host_core_exit();"),
            format!("{legacy}\n  WM_narwhal_host_core_exit();"),
            format!("{new}\n{old}"),
            format!("{old}\n  (void)WM_narwhal_host_core_exit();"),
        ] {
            let f = Fixture::new();
            let path = f.0.join(relative);
            let original = fs::read_to_string(&path).unwrap();
            fs::write(&path, original.replacen(old, &bad, 1)).unwrap();
            let before = plan_fixture_bytes(&f);
            assert!(apply(&f.0, true).is_err(), "accepted check: {bad}");
            assert!(apply(&f.0, false).is_err(), "accepted repair: {bad}");
            assert_eq!(before, plan_fixture_bytes(&f));
            assert!(!f.0.join("windowmanager/WM_narwhal_host_core.hh").exists());
        }
    }
    #[test]
    fn caller_guard_upgrades_installed_exit_ex_and_precedes_libc_exit() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let (relative, caller, guard) = edits()
            .into_iter()
            .find(|(_, old, _)| old.starts_with("void WM_exit(") && old.ends_with('{'))
            .unwrap();
        let path = f.0.join(relative);
        let installed = fs::read_to_string(&path).unwrap();
        let body = "\n  WM_exit_ex(C, true, true);\n  exit(exit_code);\n}";
        // Reproduce the previously installed state: guarded callee, raw caller.
        fs::write(
            &path,
            installed.replacen(&guard, &format!("{caller}{body}"), 1),
        )
        .unwrap();
        let before = plan_fixture_bytes(&f);
        assert!(apply(&f.0, true).is_err());
        assert_eq!(before, plan_fixture_bytes(&f));
        apply(&f.0, false).unwrap();
        let upgraded = fs::read_to_string(&path).unwrap();
        assert!(upgraded.contains(&format!(
            "{caller}\n  if (!WM_narwhal_host_core_exit()) {{\n    return;\n  }}{body}"
        )));
        assert_eq!(upgraded.matches("WM_narwhal_host_core_exit").count(), 2);
        apply(&f.0, true).unwrap();
        apply(&f.0, false).unwrap();
        assert_eq!(upgraded, fs::read_to_string(path).unwrap());
    }
    #[test]
    fn missing_mutated_duplicate_caller_refused_before_writes() {
        let (_, caller, guard) = edits()
            .into_iter()
            .find(|(_, old, _)| old.starts_with("void WM_exit(") && old.ends_with('{'))
            .unwrap();
        for bad in [
            caller.replace("WM_exit(", "changed_exit("),
            format!("{caller}\n{caller}"),
            guard.replace(
                "!WM_narwhal_host_core_exit()",
                "WM_narwhal_host_core_exit()",
            ),
            guard.replace("return;", "/* refusal removed */"),
            format!("{guard}\n  WM_narwhal_host_core_exit();"),
            format!("{caller}\n  WM_narwhal_host_core_exit();"),
        ] {
            for installed in [false, true] {
                let f = Fixture::new();
                if installed {
                    apply(&f.0, false).unwrap();
                }
                let path = f.0.join("windowmanager/intern/wm_init_exit.cc");
                let text = fs::read_to_string(&path).unwrap();
                let target = if installed { guard.as_str() } else { caller };
                fs::write(&path, text.replacen(target, &bad, 1)).unwrap();
                let before = plan_fixture_bytes(&f);
                assert!(apply(&f.0, true).is_err(), "accepted check: {bad}");
                assert!(apply(&f.0, false).is_err(), "accepted repair: {bad}");
                assert_eq!(before, plan_fixture_bytes(&f));
                if !installed {
                    assert!(!f.0.join("windowmanager/WM_narwhal_host_core.hh").exists());
                }
            }
        }
    }
    #[test]
    fn returning_exit_declaration_and_guards_are_installed_together() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let api = fs::read_to_string(f.0.join("windowmanager/WM_api.hh")).unwrap();
        assert!(api.contains("void WM_exit(bContext *C, int exit_code);"));
        assert!(!api.contains("ATTR_NORETURN"));
        let source = fs::read_to_string(f.0.join("windowmanager/intern/wm_init_exit.cc")).unwrap();
        for entry in [
            "void WM_exit(bContext *C, const int exit_code)\n{",
            "void WM_exit_ex(bContext *C, const bool do_python_exit, const bool do_user_exit_actions)\n{",
        ] {
            assert!(source.contains(&format!(
                "{entry}\n  if (!WM_narwhal_host_core_exit()) {{\n    return;\n  }}"
            )));
        }
        apply(&f.0, true).unwrap();
    }
    #[test]
    fn changed_duplicate_missing_exit_declarations_fail_before_writes() {
        let (_, old, new) = edits()
            .into_iter()
            .find(|(path, _, _)| *path == "windowmanager/WM_api.hh")
            .unwrap();
        for installed in [false, true] {
            for bad in [
                String::new(),
                old.replace("int exit_code", "long exit_code"),
                new.replace("int exit_code", "long exit_code"),
                format!("{old}\n{old}"),
                format!("{new}\n{old}"),
                format!("{new}\nvoid WM_exit(bContext *C, long exit_code);"),
            ] {
                let f = Fixture::new();
                if installed {
                    apply(&f.0, false).unwrap();
                }
                let path = f.0.join("windowmanager/WM_api.hh");
                fs::write(&path, &bad).unwrap();
                let before = plan_fixture_bytes(&f);
                assert!(apply(&f.0, true).is_err(), "accepted check: {bad}");
                assert!(apply(&f.0, false).is_err(), "accepted repair: {bad}");
                assert_eq!(before, plan_fixture_bytes(&f));
                if !installed {
                    assert!(!f.0.join("windowmanager/WM_narwhal_host_core.hh").exists());
                }
            }
        }
    }
    fn plan_fixture_bytes(f: &Fixture) -> Vec<(PathBuf, Vec<u8>)> {
        let mut paths: Vec<_> = edits().into_iter().map(|(p, _, _)| f.0.join(p)).collect();
        paths.sort();
        paths.dedup();
        paths
            .into_iter()
            .map(|p| {
                let bytes = fs::read(&p).unwrap();
                (p, bytes)
            })
            .collect()
    }
    #[test]
    fn input_hook_consumes_through_filter_path_and_refuses_mutation() {
        let f = Fixture::new();
        let path = f.0.join("windowmanager/intern/wm_event_system.cc");
        apply(&f.0, false).unwrap();
        let patched = fs::read_to_string(&path).unwrap();
        assert_eq!(patched.matches(INPUT_CALL).count(), 1);
        let hook = patched.split_once(INPUT_CALL).unwrap().1;
        assert!(hook.starts_with(
            "C, &win, event)) {\n        BLI_remlink(&win.runtime->event_queue, event);\n        wm_event_free_last_handled(&win, event);\n        continue;"
        ));
        apply(&f.0, true).unwrap();
        // A neutralized or reordered installed hook is never accepted or re-stacked.
        for mutated in [
            patched.replacen(
                "if (WM_narwhal_host_core_input(",
                "if (false && WM_narwhal_host_core_input(",
                1,
            ),
            patched.replacen(
                "        continue;\n      }\n\n#ifdef WITH_XR",
                "      }\n\n#ifdef WITH_XR",
                1,
            ),
            patched.replacen(
                "        wm_event_free_last_handled(&win, event);\n        continue;",
                "        continue;",
                1,
            ),
        ] {
            assert_ne!(mutated, patched);
            fs::write(&path, &mutated).unwrap();
            assert!(apply(&f.0, true).is_err());
            assert!(apply(&f.0, false).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), mutated);
        }
        // A stray hook beside an untouched anchor (a partial or foreign install) would
        // otherwise be stacked into a second, unguarded consumer: refuse it.
        let stray = Fixture::new();
        let stray_path = stray.0.join("windowmanager/intern/wm_event_system.cc");
        let text = fs::read_to_string(&stray_path).unwrap();
        fs::write(
            &stray_path,
            format!("{text}if (WM_narwhal_host_core_input(C, &win, event)) {{}}\n"),
        )
        .unwrap();
        assert!(apply(&stray.0, false).is_err());
        assert!(
            !stray
                .0
                .join("windowmanager/WM_narwhal_host_core.hh")
                .exists()
        );
        // A changed upstream anchor is refused before any file is written.
        let fresh = Fixture::new();
        let event = fresh.0.join("windowmanager/intern/wm_event_system.cc");
        let original = fs::read_to_string(&event).unwrap();
        fs::write(
            &event,
            original.replacen("#ifdef WITH_XR_OPENXR", "#if WITH_XR_OPENXR", 1),
        )
        .unwrap();
        assert!(apply(&fresh.0, false).is_err());
        assert!(
            !fresh
                .0
                .join("windowmanager/WM_narwhal_host_core.hh")
                .exists()
        );
    }
    #[test]
    fn missing_anchor_is_preflighted() {
        let f = Fixture::new();
        let event = f.0.join("windowmanager/intern/wm_event_system.cc");
        let before = fs::read(&event).unwrap();
        fs::write(
            f.0.join("windowmanager/intern/wm_init_exit.cc"),
            "changed source",
        )
        .unwrap();
        assert!(apply(&f.0, false).is_err());
        assert_eq!(before, fs::read(event).unwrap());
        assert!(!f.0.join("windowmanager/WM_narwhal_host_core.hh").exists());
    }
    #[test]
    fn source_mutation_and_copy_mutation_are_rejected() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let shim = f.0.join("windowmanager/intern/wm_narwhal_host_core.cc");
        fs::write(&shim, "mutated shim").unwrap();
        assert!(apply(&f.0, true).is_err());
        apply(&f.0, false).unwrap();
        let cmake = f.0.join("windowmanager/CMakeLists.txt");
        let text = fs::read_to_string(&cmake)
            .unwrap()
            .replace("Threads::Threads", "mutated_threads");
        fs::write(cmake, text).unwrap();
        assert!(apply(&f.0, true).is_err());
        assert!(apply(&f.0, false).is_err());
    }
    #[test]
    fn scene_publication_is_compiled_and_exported_by_name_only() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let shim = f.0.join("windowmanager/intern/wm_narwhal_scene.cc");
        assert_eq!(fs::read_to_string(&shim).unwrap(), SCENE);
        let cmake = fs::read_to_string(f.0.join("windowmanager/CMakeLists.txt")).unwrap();
        assert_eq!(cmake.matches("  intern/wm_narwhal_scene.cc\n").count(), 1);
        assert!(cmake.contains(
            "intern/wm_narwhal_host_core.cc intern/wm_narwhal_scene.cc intern/wm_narwhal_hooks.cc PROPERTIES COMPILE_OPTIONS \"-fexceptions\""
        ));
        for option in [
            "\"LINKER:--undefined=nh_scene_publish_mesh\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_publish_mesh\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_set_properties\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_object_new\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_remove\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_app_collection\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_append_material\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_select\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_rna_set\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_data_new\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_data_remove\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_polylines\"",
            "\"LINKER:--export-dynamic-symbol=nh_scene_render\"",
        ] {
            assert_eq!(cmake.matches(option).count(), 1, "{option}");
        }
        // Windows: every entry point exported from the executable, inside the WIN32 branch.
        let windows = &cmake[cmake.find("elseif(WIN32)").expect("windows export branch")..];
        assert!(windows.contains("\"LINKER:/INCLUDE:nh_scene_publish_mesh\""));
        let shim_exports: Vec<&str> = SCENE
            .match_indices("extern \"C\" int32_t nh_scene_")
            .map(|(at, _)| {
                let name = &SCENE[at + "extern \"C\" int32_t ".len()..];
                &name[..name.find('(').unwrap()]
            })
            .collect();
        assert_eq!(shim_exports.len(), 12, "{shim_exports:?}");
        for name in shim_exports {
            let unix = format!("\"LINKER:--export-dynamic-symbol={name}\"");
            let win = format!("\"LINKER:/EXPORT:{name}\"");
            assert_eq!(cmake.matches(&unix).count(), 1, "{unix}");
            assert_eq!(windows.matches(&win).count(), 1, "{win}");
        }
        let map = f.0.join(SYMBOLS);
        let text = fs::read_to_string(&map).unwrap();
        assert_eq!(text.matches("nh_scene_*;").count(), 1);
        assert!(text.find("nh_scene_*;").unwrap() < text.find("local:").unwrap());
        // Mutating or losing the export refuses, and a re-run never stacks a second one.
        fs::write(&map, text.replace("nh_scene_*;", "nh_scene_x;")).unwrap();
        assert!(apply(&f.0, true).is_err());
        assert!(apply(&f.0, false).is_err());
        fs::write(&map, &text).unwrap();
        fs::write(&shim, "mutated scene shim").unwrap();
        assert!(apply(&f.0, true).is_err());
        apply(&f.0, false).unwrap();
        apply(&f.0, false).unwrap();
        assert_eq!(fs::read_to_string(&map).unwrap(), text);
        assert_eq!(fs::read_to_string(&shim).unwrap(), SCENE);
    }
    #[test]
    fn native_hooks_are_compiled_exported_and_tracked() {
        let f = Fixture::new();
        apply(&f.0, false).unwrap();
        let hooks = f.0.join("windowmanager/intern/wm_narwhal_hooks.cc");
        assert_eq!(fs::read_to_string(&hooks).unwrap(), HOOKS);
        let cmake = fs::read_to_string(f.0.join("windowmanager/CMakeLists.txt")).unwrap();
        assert_eq!(cmake.matches("  intern/wm_narwhal_hooks.cc\n").count(), 1);
        assert!(
            cmake
                .contains("intern/wm_narwhal_hooks.cc PROPERTIES COMPILE_OPTIONS \"-fexceptions\"")
        );
        // The host services table names every clipboard and timer export.
        for name in [
            "narwhal_host_core_clipboard_get",
            "narwhal_host_core_clipboard_set",
            "narwhal_host_core_timer_schedule",
            "narwhal_host_core_timer_cancel",
        ] {
            assert!(SERVICE_EXPORTS.contains(&name), "{name}");
            assert_eq!(
                SHIM.matches(&format!("    {name},\n")).count(),
                1,
                "{name} in table"
            );
        }
        assert!(HOOKS.contains("WM_clipboard_text_get(primary, true, &len)"));
        assert!(HOOKS.contains("WM_clipboard_text_set(text.c_str(), primary)"));
        // A mutated hooks file is reported by --check and restored by apply.
        fs::write(&hooks, "mutated hooks").unwrap();
        assert!(apply(&f.0, true).is_err());
        apply(&f.0, false).unwrap();
        assert_eq!(fs::read_to_string(&hooks).unwrap(), HOOKS);
    }
}
