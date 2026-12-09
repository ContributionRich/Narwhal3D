//! Native painter (#214/#217, blocker A4). Argument is Blender's source/blender directory.
//! Compile with rustc --edition 2024; no external crates or Python required.
//!
//! Installs the thin draw-list painter and BLF measurement service
//! (blender_patches/native_painter/) and the `_narwhal_painter` publication module, and
//! paints published lists in the window composition pass: stage 0 just before the
//! window-manager draw callbacks, stage 1 just after the host overlay callbacks, both
//! before native floating menus. Every anchor is stock Blender 5.2.2 text that the
//! other runtime patches leave intact, so this patch composes with them in any order.
use std::{
    env, fs,
    path::{Path, PathBuf},
};
const PAINTER: &str = include_str!("native_painter/wm_narwhal_painter.cc");
const PAINTER_HEADER: &str = include_str!("native_painter/WM_narwhal_painter.hh");
const MODULE: &str = include_str!("native_painter/bpy_narwhal_painter.cc");
const MODULE_HEADER: &str = include_str!("native_painter/bpy_narwhal_painter.hh");
const DRAW: &str = "windowmanager/intern/wm_draw.cc";
const WINDOW: &str = "windowmanager/intern/wm_window.cc";
const WM_CMAKE: &str = "windowmanager/CMakeLists.txt";
const PY_CMAKE: &str = "python/intern/CMakeLists.txt";
const PY_INIT: &str = "python/intern/bpy_interface.cc";
const STAGE0: &str = "  wmWindowViewport_ex(win, 0.0f);\n\n  wm_draw_callbacks(win);\n";
const STAGE1: &str = "  wmWindowViewport(win);\n\n  /* Blend in floating regions (menus). */\n";
const BLIT: &str = "      if (region.overlap == false) {\n        /* Blit from off-screen buffer. */\n        wm_draw_region_blit(&region, view);\n      }\n";
const BLIT_CONTEXT: &str = "  /* Blit non-overlapping area regions. */\n  ED_screen_areas_iter (win, screen, area) {\n    for (ARegion &region : area->regionbase) {\n      if (!region.runtime->visible) {\n        continue;\n      }\n\n";
const FREE: &str = "  BKE_screen_area_map_free(&win->global_areas);\n";
const FREE_DECL: &str = "void wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n";
static BLIT_ANCHOR: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("{BLIT_CONTEXT}{BLIT}"));
fn edits() -> Vec<(&'static str, &'static str, String)> {
    vec![
        (DRAW, "#include \"WM_api.hh\"\n", "#include \"WM_api.hh\"\n#include \"WM_narwhal_painter.hh\"\n".into()),
        (
            DRAW,
            STAGE0,
            "  wmWindowViewport_ex(win, 0.0f);\n\n  /* NARWHAL_NATIVE_PAINTER_V1: stage-0 draw lists, no Python. */\n  WM_narwhal_painter_draw(win, 0);\n  wm_draw_callbacks(win);\n".into(),
        ),
        (
            DRAW,
            STAGE1,
            "  wmWindowViewport(win);\n  /* NARWHAL_NATIVE_PAINTER_V1: stage-1 draw lists, after host overlays. */\n  WM_narwhal_painter_draw(win, 1);\n\n  /* Blend in floating regions (menus). */\n".into(),
        ),
        (
            DRAW,
            BLIT_ANCHOR.as_str(),
            format!("{BLIT_CONTEXT}      if (region.overlap == false) {{\n        /* Blit from off-screen buffer. */\n        wm_draw_region_blit(&region, view);\n        /* NARWHAL_NATIVE_PAINTER_V1: region draw lists over this region, no Python. */\n        WM_narwhal_painter_draw_region(win, &region);\n      }}\n"),
        ),
        (
            WINDOW,
            FREE_DECL,
            format!("/* NARWHAL_NATIVE_PAINTER_V1: drop lists published for a freed window. */\nvoid WM_narwhal_painter_forget_window(const wmWindow *win);\n\n{FREE_DECL}"),
        ),
        (WINDOW, FREE, format!("{FREE}  WM_narwhal_painter_forget_window(win);\n")),
        (
            WM_CMAKE,
            "  intern/wm_draw.cc\n",
            "  intern/wm_draw.cc\n  intern/wm_narwhal_painter.cc\n  WM_narwhal_painter.hh\n".into(),
        ),
        (
            PY_CMAKE,
            "  bpy_interface.cc\n",
            "  bpy_interface.cc\n  bpy_narwhal_painter.cc\n  bpy_narwhal_painter.hh\n".into(),
        ),
        (
            PY_INIT,
            "#include \"../generic/bl_math_py_api.hh\"\n",
            "#include \"../generic/bl_math_py_api.hh\"\n#include \"bpy_narwhal_painter.hh\"\n".into(),
        ),
        (
            PY_INIT,
            "    {\"bl_math\", BPyInit_bl_math},\n",
            "    {\"bl_math\", BPyInit_bl_math},\n    {\"_narwhal_painter\", BPyInit__narwhal_painter},\n".into(),
        ),
    ]
}
const OWNED: [(&str, &str); 4] = [
    ("windowmanager/intern/wm_narwhal_painter.cc", PAINTER),
    ("windowmanager/WM_narwhal_painter.hh", PAINTER_HEADER),
    ("python/intern/bpy_narwhal_painter.cc", MODULE),
    ("python/intern/bpy_narwhal_painter.hh", MODULE_HEADER),
];
fn regular(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!("not a regular source: {}", path.display()));
    }
    Ok(())
}
fn plan(root: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for (relative, old, new) in edits() {
        let path = root.join(relative);
        if !files.iter().any(|(p, _)| p == &path) {
            regular(&path)?;
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            files.push((path.clone(), text));
        }
        let text = &mut files.iter_mut().find(|(p, _)| p == &path).unwrap().1;
        if text.matches(new.as_str()).count() == 1 {
            // Installed: the anchor must not appear again outside the installed block.
            if text.replacen(new.as_str(), "", 1).contains(old) {
                return Err(format!("duplicate anchor: {relative}: {}", old.trim_end()));
            }
            continue;
        }
        if text.matches(old).count() != 1 {
            return Err(format!(
                "missing, changed or ambiguous anchor: {relative}: {}",
                old.trim_end()
            ));
        }
        *text = text.replacen(old, &new, 1);
    }
    let draw = &files.iter().find(|(p, _)| p.ends_with(DRAW)).unwrap().1;
    for stage in [
        "WM_narwhal_painter_draw(win, 0);",
        "WM_narwhal_painter_draw(win, 1);",
        "WM_narwhal_painter_draw_region(win, &region);",
    ] {
        if draw.matches(stage).count() != 1 {
            return Err(format!("changed or duplicate painter call: {DRAW}: {stage}"));
        }
    }
    for (relative, text) in OWNED {
        let path = root.join(relative);
        if fs::symlink_metadata(&path).is_ok() {
            regular(&path)?;
        }
        files.push((path, text.into()));
    }
    Ok(files)
}
fn apply(root: &Path, check: bool) -> Result<(), String> {
    // Validate every anchor before changing any file.
    let files = plan(root)?;
    for (path, text) in &files {
        if check && fs::read_to_string(path).ok().as_deref() != Some(text) {
            return Err(format!("native painter patch missing or changed: {}", path.display()));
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
        eprintln!("usage: apply_native_painter SOURCE/source/blender [--check]");
        std::process::exit(2);
    }
    if let Err(e) = apply(Path::new(&args[0]), args.len() == 2) {
        eprintln!("native painter: {e}");
        std::process::exit(1);
    }
    println!("native painter patch: OK");
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    // Miniature stock texts holding every anchor, plus the neighbouring text other
    // runtime patches rely on (window overlay, host core, preclose).
    const STOCK_DRAW: &str = "#include \"WM_api.hh\"\n\nvoid wm_draw_window_onscreen()\n{\n  /* Blit non-overlapping area regions. */\n  ED_screen_areas_iter (win, screen, area) {\n    for (ARegion &region : area->regionbase) {\n      if (!region.runtime->visible) {\n        continue;\n      }\n\n      if (region.overlap == false) {\n        /* Blit from off-screen buffer. */\n        wm_draw_region_blit(&region, view);\n      }\n    }\n  }\n\n  /* Needs zero offset here or it looks blurry. #128112. */\n  wmWindowViewport_ex(win, 0.0f);\n\n  wm_draw_callbacks(win);\n  wmWindowViewport(win);\n\n  /* Blend in floating regions (menus). */\n}\n";
    const OVERLAY_DRAW: &str = "#ifdef WITH_PYTHON\n#  include \"BPY_window_draw.hh\"\n#endif\n\n#include \"WM_api.hh\"\n\nvoid wm_draw_window_onscreen()\n{\n  /* Blit non-overlapping area regions. */\n  ED_screen_areas_iter (win, screen, area) {\n    for (ARegion &region : area->regionbase) {\n      if (!region.runtime->visible) {\n        continue;\n      }\n\n      if (region.overlap == false) {\n        /* Blit from off-screen buffer. */\n        wm_draw_region_blit(&region, view);\n      }\n    }\n  }\n\n  /* Needs zero offset here or it looks blurry. #128112. */\n  wmWindowViewport_ex(win, 0.0f);\n\n  wm_draw_callbacks(win);\n#ifdef WITH_PYTHON\n  BPY_callback_window_draw(C, win);\n#endif\n  wmWindowViewport(win);\n\n  /* Blend in floating regions (menus). */\n}\n";
    const WINDOW_TEXT: &str = "#include \"WM_narwhal_host_core.hh\"\n#include \"WM_api.hh\"\n#include \"WM_narwhal_close.hh\"\nvoid wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n  NarwhalHostCoreLifetimeGuard host_core_lifetime;\n  BKE_screen_area_map_free(&win->global_areas);\n}\n";
    const WM_CMAKE_TEXT: &str = "set(SRC\n  intern/wm_draw.cc\n  intern/wm_event_system.cc\n  intern/wm_narwhal_host_core.cc\n)\n";
    const PY_CMAKE_TEXT: &str = "set(SRC\n  bpy_interface.cc\n  bpy_interface_atexit.cc\n)\n";
    const PY_INIT_TEXT: &str = "#include \"../generic/bl_math_py_api.hh\"\nstatic _inittab bpy_internal_modules[] = {\n    {\"bl_math\", BPyInit_bl_math},\n    {\"imbuf\", BPyInit_imbuf},\n};\n";
    fn tree(draw: &str) -> PathBuf {
        let root = env::temp_dir().join(format!(
            "native-painter-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&root);
        for (relative, text) in [
            (DRAW, draw),
            (WINDOW, WINDOW_TEXT),
            (WM_CMAKE, WM_CMAKE_TEXT),
            (PY_CMAKE, PY_CMAKE_TEXT),
            (PY_INIT, PY_INIT_TEXT),
        ] {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }
    fn read(root: &Path, relative: &str) -> String {
        fs::read_to_string(root.join(relative)).unwrap()
    }
    #[test]
    fn applies_exactly_once_around_the_window_overlay_and_is_idempotent() {
        for draw in [STOCK_DRAW, OVERLAY_DRAW] {
            let root = tree(draw);
            assert!(apply(&root, true).is_err(), "check must fail before applying");
            apply(&root, false).unwrap();
            apply(&root, true).unwrap();
            let first: Vec<String> =
                [DRAW, WINDOW, WM_CMAKE, PY_CMAKE, PY_INIT].iter().map(|r| read(&root, r)).collect();
            apply(&root, false).unwrap();
            let second: Vec<String> =
                [DRAW, WINDOW, WM_CMAKE, PY_CMAKE, PY_INIT].iter().map(|r| read(&root, r)).collect();
            assert_eq!(first, second, "idempotent");
            let text = read(&root, DRAW);
            let stage0 = text.find("WM_narwhal_painter_draw(win, 0);").unwrap();
            let callbacks = text.find("  wm_draw_callbacks(win);").unwrap();
            let stage1 = text.find("WM_narwhal_painter_draw(win, 1);").unwrap();
            let menus = text.find("/* Blend in floating regions (menus). */").unwrap();
            assert!(stage0 < callbacks && callbacks < stage1 && stage1 < menus);
            if draw == OVERLAY_DRAW {
                // The overlay patch's own installed block stays byte-identical.
                assert!(text.contains("  wm_draw_callbacks(win);\n#ifdef WITH_PYTHON\n  BPY_callback_window_draw(C, win);\n#endif\n  wmWindowViewport(win);\n"));
                assert!(text.find("BPY_callback_window_draw").unwrap() < stage1);
                assert!(text.contains("#ifdef WITH_PYTHON\n#  include \"BPY_window_draw.hh\"\n#endif\n\n#include \"WM_api.hh\"\n"));
            }
            let window = read(&root, WINDOW);
            // Host-core and preclose include/guard blocks stay byte-identical.
            assert!(window.contains("#include \"WM_narwhal_host_core.hh\"\n#include \"WM_api.hh\"\n#include \"WM_narwhal_close.hh\"\n"));
            assert!(window.contains("void wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n  NarwhalHostCoreLifetimeGuard"));
            assert!(window.contains("global_areas);\n  WM_narwhal_painter_forget_window(win);\n"));
            assert!(read(&root, WM_CMAKE).contains("  intern/wm_event_system.cc\n  intern/wm_narwhal_host_core.cc\n"));
            assert!(read(&root, PY_INIT).contains("{\"_narwhal_painter\", BPyInit__narwhal_painter},"));
            for (relative, text) in OWNED {
                assert_eq!(read(&root, relative), text);
            }
            fs::remove_dir_all(root).unwrap();
        }
    }
    #[test]
    fn refuses_missing_ambiguous_or_mutated_anchors_without_writing() {
        for (relative, from, to) in [
            (DRAW, "  wm_draw_callbacks(win);\n", "  wm_draw_callbacks_v2(win);\n"),
            (DRAW, "  /* Blend in floating regions (menus). */\n", ""),
            (WINDOW, "  BKE_screen_area_map_free(&win->global_areas);\n", "  BKE_screen_area_map_free(&win->global_areas);\n  BKE_screen_area_map_free(&win->global_areas);\n"),
            (PY_INIT, "    {\"bl_math\", BPyInit_bl_math},\n", ""),
            (WM_CMAKE, "  intern/wm_draw.cc\n", "  intern/wm_drawing.cc\n"),
        ] {
            let root = tree(STOCK_DRAW);
            let path = root.join(relative);
            let mutated = read(&root, relative).replacen(from, to, 1);
            fs::write(&path, &mutated).unwrap();
            let before: Vec<String> =
                [DRAW, WINDOW, WM_CMAKE, PY_CMAKE, PY_INIT].iter().map(|r| read(&root, r)).collect();
            assert!(apply(&root, false).is_err(), "{relative}: {from:?}");
            let after: Vec<String> =
                [DRAW, WINDOW, WM_CMAKE, PY_CMAKE, PY_INIT].iter().map(|r| read(&root, r)).collect();
            assert_eq!(before, after, "no partial write");
            assert!(!root.join(OWNED[0].0).exists());
            fs::remove_dir_all(root).unwrap();
        }
    }
    #[test]
    fn check_detects_a_removed_paint_call_or_edited_owned_source() {
        let root = tree(OVERLAY_DRAW);
        apply(&root, false).unwrap();
        let path = root.join(DRAW);
        let text = read(&root, DRAW).replace("  WM_narwhal_painter_draw(win, 1);\n", "");
        fs::write(&path, text).unwrap();
        assert!(apply(&root, true).is_err());
        // A damaged installation is refused, never silently repaired on top.
        assert!(apply(&root, false).is_err());
        fs::remove_dir_all(root).unwrap();
        let root = tree(OVERLAY_DRAW);
        apply(&root, false).unwrap();
        fs::write(root.join(OWNED[0].0), "/* edited */").unwrap();
        assert!(apply(&root, true).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn owned_sources_carry_the_marker_and_never_call_python_from_the_painter() {
        assert!(PAINTER.contains("NARWHAL_NATIVE_PAINTER_V1"));
        for forbidden in ["Python.h", "PyObject", "PyGILState", "PyErr"] {
            assert!(!PAINTER.contains(forbidden), "painter must not touch Python: {forbidden}");
            assert!(!PAINTER_HEADER.contains(forbidden));
        }
        assert!(!MODULE.contains("PyObject_Call"), "publication never calls back into Python");
        assert!(PAINTER.contains("BLF_width_and_height"), "measurement uses the binding's BLF call");
    }
}
