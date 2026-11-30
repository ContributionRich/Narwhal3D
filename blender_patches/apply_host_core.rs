//! Native #215 pilot patcher. Argument is Blender's source/blender directory.
//! Compile with rustc --edition 2024; no external crates or Python required.
use std::{
    env, fs,
    path::{Path, PathBuf},
};
const SHIM: &str = include_str!("../native/host_core/host/wm_narwhal_host_core.cc");
const HEADER: &str = include_str!("../native/host_core/host/WM_narwhal_host_core.hh");
const ABI: &str = include_str!("../native/host_core/include/host_core.h");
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
  set_source_files_properties(intern/wm_narwhal_host_core.cc PROPERTIES COMPILE_OPTIONS "-fexceptions")
elseif(MSVC)
  set_source_files_properties(intern/wm_narwhal_host_core.cc PROPERTIES COMPILE_OPTIONS "/EHsc")
else()
  message(FATAL_ERROR "host_core pilot exception boundary requires a qualified compiler")
endif()
"#;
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
        ("windowmanager/intern/wm_init_exit.cc", "void WM_exit_ex(bContext *C, const bool do_python_exit, const bool do_user_exit_actions)\n{",
         "void WM_exit_ex(bContext *C, const bool do_python_exit, const bool do_user_exit_actions)\n{\n  WM_narwhal_host_core_exit();".into()),
        ("windowmanager/intern/wm_files.cc", "bool WM_file_read(bContext *C,\n                  const char *filepath,\n                  const bool use_scripts_autoexec_check,\n                  ReportList *reports)\n{", "bool WM_file_read(bContext *C,\n                  const char *filepath,\n                  const bool use_scripts_autoexec_check,\n                  ReportList *reports)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return false;\n  }".into()),
        ("windowmanager/intern/wm_files.cc", "void wm_homefile_read_ex(bContext *C,\n                         const wmHomeFileRead_Params *params_homefile,\n                         ReportList *reports,\n                         wmFileReadPost_Params **r_params_file_read_post)\n{", "void wm_homefile_read_ex(bContext *C,\n                         const wmHomeFileRead_Params *params_homefile,\n                         ReportList *reports,\n                         wmFileReadPost_Params **r_params_file_read_post)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/intern/wm_window.cc", "void wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{", "void wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/intern/wm_window.cc", "void wm_window_close(bContext *C, wmWindowManager *wm, wmWindow *win)\n{", "void wm_window_close(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/intern/wm.cc", "void wm_close_and_free(bContext *C, wmWindowManager *wm)\n{", "void wm_close_and_free(bContext *C, wmWindowManager *wm)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  if (!host_core_lifetime) {\n    return;\n  }".into()),
        ("windowmanager/CMakeLists.txt", "  intern/wm_event_system.cc\n",
         "  intern/wm_event_system.cc\n  intern/wm_narwhal_host_core.cc\n  WM_narwhal_host_core.hh\n  narwhal_host_core_abi.h\n".into()),
        ("windowmanager/CMakeLists.txt", "blender_add_lib_nolist(bf_windowmanager \"${SRC}\" \"${INC}\" \"${INC_SYS}\" \"${LIB}\")",
         format!("blender_add_lib_nolist(bf_windowmanager \"${{SRC}}\" \"${{INC}}\" \"${{INC_SYS}}\" \"${{LIB}}\")\n{CMAKE}")),
    ]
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
        if text.matches(&new).count() == 1 {
            // Remove the installed block before checking for duplicate anchors.
            if text.replacen(&new, "", 1).contains(old) {
                return Err(format!("duplicate anchor: {relative}"));
            }
            continue;
        }
        if text.matches(old).count() != 1
            || text.contains("WM_narwhal_host_core_tick(C);") && old.starts_with("void wm_event")
            || text.contains("WM_narwhal_host_core_exit();") && old.starts_with("void WM_exit")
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
    ] {
        let path = root.join(relative);
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.is_file() || meta.file_type().is_symlink() {
                return Err(format!("not a regular destination: {}", path.display()));
            }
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
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = env::temp_dir().join(format!(
                "host-core-patcher-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("windowmanager/intern")).unwrap();
            let mut originals = std::collections::BTreeMap::<&str, String>::new();
            for (path, old, _) in edits() {
                originals
                    .entry(path)
                    .or_default()
                    .push_str(&format!("{old}\n"));
            }
            for (path, text) in originals {
                fs::write(root.join(path), text).unwrap();
            }
            Self(root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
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
}
