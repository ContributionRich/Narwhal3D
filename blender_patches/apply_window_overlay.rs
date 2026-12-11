//! Apply Narwhal's window POST_PIXEL Python bridge (Blender 5.2.2).
//! Argument is Blender's `source/blender` directory.
//! Compile with `rustc +1.95.0 --edition 2024`; no external crates or Python required.
//!
//! Validates the complete four-path plan before writing any file, is idempotent on
//! already-patched source, and supports `--check` for read-only provenance verification.
//!
//! OURS API: `bpy.types.Window.draw_handler_add(callback, args, 'POST_PIXEL') -> capsule`;
//! `bpy.types.Window.draw_handler_remove(handle)`. Both are classmethods, positional-only.
//! Keep the handle alive: its destructor unregisters. Removal is idempotent for a valid
//! Window handle, including after WM cleanup. Wrong-kind capsules raise ValueError.
//! Registrations are global, nonpersistent across WM destruction/file load; callers must
//! remove stale handles and re-register after load. No persistent callback option.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const DRAW: &str = "windowmanager/intern/wm_draw.cc";
const CALLBACK: &str = "python/intern/bpy_rna_callback.cc";
const CAPI: &str = "python/intern/bpy_rna_types_capi.cc";
const HEADER: &str = "python/BPY_window_draw.hh";
#[cfg(test)]
const NATIVE_INPUTS: [&str; 4] = [DRAW, CALLBACK, CAPI, HEADER];
const SOURCE_INPUTS: [&str; 3] = [DRAW, CALLBACK, CAPI];

const HEADER_TEXT: &str = r#"/* SPDX-FileCopyrightText: 2026 Blender Authors
 *
 * SPDX-License-Identifier: GPL-2.0-or-later */
#pragma once

namespace blender {
struct bContext;
struct wmWindow;

/* Narwhal: global, nonpersistent Python overlays after editor composition. */
void BPY_callback_window_draw(bContext *C, wmWindow *win);
}  // namespace blender
"#;

const CALLBACK_INCLUDES: &str = r#"#include <algorithm>
#include <atomic>
#include <cstring>
#include <vector>

#include "BKE_context.hh"
#include "BLI_threads.h"
#include "MEM_guardedalloc.h"
#include "GPU_matrix.hh"
#include "GPU_shader.hh"
#include "GPU_state.hh"
#include "BPY_window_draw.hh"
"#;

// Kept as one exact block so an interrupted/modified installation is rejected,
// not mistaken for a successfully applied patch just because a marker exists.
const NATIVE: &str = r#"/* Narwhal window overlay bridge: capsule owns one reference, dispatch pins records.
 * The registry deliberately does NOT own the capsule (dropping it unregisters). */
static constexpr const char *window_capsule_id = "RNA_WINDOW_DRAW_HANDLE";
struct PyWindowDrawRecord {
  PyObject *callback = nullptr;
  PyObject *args = nullptr;
  unsigned int users = 1;
  bool active = false;
};
static std::vector<PyWindowDrawRecord *> window_draw_records;
/* A capsule may be decref'd by a Python worker while the main thread has no GIL.
 * Only this count is read without the GIL; the registry itself is GIL-protected. */
static std::atomic<size_t> window_draw_count{0};
static bool window_draw_clearing = false;
static bool window_draw_dispatching = false;

static void window_draw_release(PyWindowDrawRecord *record)
{
  if (--record->users == 0) {
    MEM_delete(record);
  }
}

static void window_draw_detach(PyWindowDrawRecord *record)
{
  if (record->active) {
    record->active = false;
    auto &records = window_draw_records;
    records.erase(std::remove(records.begin(), records.end(), record), records.end());
    window_draw_count.store(records.size());
  }
  /* Py_CLEAR may run destructors which remove other handles or re-enter cleanup. */
  Py_CLEAR(record->callback);
  Py_CLEAR(record->args);
}

static void window_draw_capsule_destructor(PyObject *capsule)
{
  auto *record = static_cast<PyWindowDrawRecord *>(
      PyCapsule_GetPointer(capsule, window_capsule_id));
  if (record == nullptr) {
    PyErr_Clear();
    return;
  }
  window_draw_detach(record);
  window_draw_release(record);
}

static PyObject *window_draw_add(PyObject *args)
{
  PyObject *cls, *callback, *callback_args;
  const char *stage;
  if (!PyArg_ParseTuple(args, "OOO!s:Window.draw_handler_add",
                        &cls, &callback, &PyTuple_Type, &callback_args, &stage))
  {
    return nullptr;
  }
  if (!PyCallable_Check(callback)) {
    PyErr_SetString(PyExc_TypeError, "callback must be callable");
    return nullptr;
  }
  if (std::strcmp(stage, "POST_PIXEL") != 0) {
    PyErr_SetString(PyExc_ValueError, "Window draw_type must be 'POST_PIXEL'");
    return nullptr;
  }
  if (!BLI_thread_is_main() || window_draw_clearing || Py_IsFinalizing()) {
    PyErr_SetString(PyExc_RuntimeError, "Window handlers require the main thread outside cleanup");
    return nullptr;
  }
  auto *record = MEM_new<PyWindowDrawRecord>(__func__);
  PyObject *capsule = PyCapsule_New(record, window_capsule_id, window_draw_capsule_destructor);
  if (capsule == nullptr) {
    MEM_delete(record);
    return nullptr;
  }
  record->callback = Py_NewRef(callback);
  record->args = Py_NewRef(callback_args);
  record->active = true;
  window_draw_records.push_back(record);
  window_draw_count.store(window_draw_records.size());
  return capsule;
}

static PyObject *window_draw_remove(PyObject *args)
{
  PyObject *cls, *capsule;
  if (!PyArg_ParseTuple(args, "OO:Window.draw_handler_remove", &cls, &capsule)) {
    return nullptr;
  }
  if (!BLI_thread_is_main()) {
    PyErr_SetString(PyExc_RuntimeError, "Window handlers require the main thread");
    return nullptr;
  }
  auto *record = static_cast<PyWindowDrawRecord *>(
      PyCapsule_GetPointer(capsule, window_capsule_id));
  if (record == nullptr) {
    return nullptr;
  }
  window_draw_detach(record);
  Py_RETURN_NONE;
}

static void window_draw_clear()
{
  if (window_draw_clearing || window_draw_records.empty()) {
    return;
  }
  window_draw_clearing = true;
  std::vector<PyWindowDrawRecord *> records;
  records.swap(window_draw_records);
  window_draw_count.store(0);
  /* Invalidate and pin ALL records before releasing any Python references. */
  for (auto *record : records) {
    ++record->users;
    record->active = false;
  }
  for (auto *record : records) {
    window_draw_detach(record);
    window_draw_release(record);
  }
  window_draw_clearing = false;
}

/* The composition-stage contract has scissor testing disabled on exit. There is
 * no public GPU scissor-enable getter; do not pretend to snapshot that state.
 * Other state below is saved per callback, including the incoming bound shader.
 * The current framebuffer is intentionally NEVER rebound (offscreen capture). */
class WindowDrawGPUState {
  GPUBlend blend_ = GPU_blend_get();
  GPUDepthTest depth_ = GPU_depth_test_get();
  GPUWriteMask mask_ = GPU_write_mask_get();
  GPUFaceCullTest cull_ = GPU_face_culling_get();
  GPUStencilTest stencil_ = GPU_stencil_test_get();
  gpu::Shader *shader_ = GPU_shader_get_bound();
  int viewport_[4], scissor_[4];

 public:
  explicit WindowDrawGPUState(wmWindow *win)
  {
    GPU_viewport_size_get_i(viewport_);
    GPU_scissor_get(scissor_);
    GPU_matrix_push();
    GPU_matrix_push_projection();
    wmWindowViewport_ex(win, 0.0f);
    GPU_scissor_test(false);
    GPU_shader_unbind();
    GPU_blend(GPU_BLEND_ALPHA);
    GPU_depth_test(GPU_DEPTH_NONE);
    GPU_write_mask(GPU_WRITE_COLOR);
    GPU_face_culling(GPU_CULL_NONE);
    GPU_stencil_test(GPU_STENCIL_NONE);
  }
  ~WindowDrawGPUState()
  {
    GPU_shader_unbind();
    GPU_matrix_pop_projection();
    GPU_matrix_pop();
    GPU_viewport(viewport_[0], viewport_[1], viewport_[2], viewport_[3]);
    GPU_scissor(scissor_[0], scissor_[1], scissor_[2], scissor_[3]);
    GPU_scissor_test(false);
    GPU_blend(blend_);
    GPU_depth_test(depth_);
    GPU_write_mask(mask_);
    GPU_face_culling(cull_);
    GPU_stencil_test(stencil_);
    if (shader_ != nullptr) {
      GPU_shader_bind(shader_);
    }
  }
};

void BPY_callback_window_draw(bContext *C, wmWindow *win)
{
  /* Main-thread registry: the empty fast path does not acquire the GIL. Never
   * enter Python during/after interpreter teardown or recursively via capture. */
  if (!BLI_thread_is_main() || !Py_IsInitialized() || Py_IsFinalizing() ||
      window_draw_count.load() == 0 || window_draw_dispatching)
  {
    return;
  }
  window_draw_dispatching = true;
  PyGILState_STATE gilstate;
  bpy_context_set(C, &gilstate);

  /* Hide both kinds of temporary override BEFORE reading the real C context.
   * Restore them last, so setters cannot mutate the caller's Python override. */
  bContext_PyState py_state;
  CTX_py_state_push(C, &py_state, nullptr);
  const bContextStore *store = CTX_store_get(C);
  CTX_store_set(C, nullptr);
  wmWindow *old_window = CTX_wm_window(C);
  bScreen *old_screen = CTX_wm_screen(C);
  ScrArea *old_area = CTX_wm_area(C);
  ARegion *old_region = CTX_wm_region(C);
  Scene *old_scene = CTX_data_scene(C);
  CTX_wm_window_set(C, win);
  CTX_wm_area_set(C, nullptr);
  CTX_wm_region_set(C, nullptr);

  /* Newly registered callbacks wait for the next composition. A snapshot pins
   * records, not capsules: dropping a pending capsule still cancels its call. */
  const auto records = window_draw_records;
  for (auto *record : records) {
    ++record->users;
  }
  for (auto *record : records) {
    if (record->active) {
      WindowDrawGPUState gpu_state(win);
      /* Self-removal/WM cleanup may clear the record while the callable runs. */
      PyObject *callback = Py_NewRef(record->callback);
      PyObject *args = Py_NewRef(record->args);
      PyObject *result = PyObject_CallObject(callback, args);
      Py_DECREF(args);
      Py_DECREF(callback);
      if (result != nullptr) {
        Py_DECREF(result);
      }
      else {
        /* PyErr_Print treats SystemExit as process termination; draw errors must
         * instead remain diagnostics and leave later callbacks/native menus alive. */
        if (PyErr_ExceptionMatches(PyExc_SystemExit)) {
          PyErr_SetString(PyExc_RuntimeError, "SystemExit in Window draw callback");
        }
        PyErr_Print();
      }
    }
    window_draw_release(record);
  }

  CTX_wm_window_set(C, old_window);
  CTX_wm_screen_set(C, old_screen);
  CTX_data_scene_set(C, old_scene);
  CTX_wm_area_set(C, old_area);
  CTX_wm_region_set(C, old_region);
  CTX_store_set(C, store);
  CTX_py_state_pop(C, &py_state);
  window_draw_dispatching = false;
  bpy_context_clear(C, &gilstate);
}

"#;

const WINDOW_METHODS: &str = r#"PyDoc_STRVAR(
    pyrna_window_draw_add_doc,
    ".. classmethod:: draw_handler_add(callback, args, draw_type, /)\n"
    "\n"
    "   Register a global window overlay; only 'POST_PIXEL' is supported.\n"
    "   Calls callback(*args) after editor edges, before native floating menus.\n"
    "   args must be a tuple. Context window is the drawing window; area/region are None.\n"
    "   Coordinates are native pixels; use gpu.state.viewport_get() for dimensions.\n"
    "   Keep the returned capsule alive: its destruction unregisters the callback.\n"
    "   Nonpersistent: WM destruction/file load clears registrations; re-register after load.\n"
    "   Draw-only: do not rebind/clear framebuffers or invoke operators/capture.\n"
    "   Keep matrix stacks balanced and preserve resources owned by other callbacks.\n"
    "   May run repeatedly for stereo/capture. Request redraw when overlay state changes.\n");
PyDoc_STRVAR(
    pyrna_window_draw_remove_doc,
    ".. classmethod:: draw_handler_remove(handler, /)\n"
    "\n"
    "   Detach a Window overlay handle; repeated removal/WM-cleared handles are harmless.\n"
    "   Other capsule kinds are rejected. Main thread only. Request redraw after removal.\n");

static PyMethodDef pyrna_window_methods[] = {
    {nullptr, nullptr, 0, nullptr}, /* #BPY_rna_window_screenshot_method_def */
    {"draw_handler_add",
     static_cast<PyCFunction>(pyrna_callback_classmethod_add),
     METH_VARARGS | METH_CLASS,
     pyrna_window_draw_add_doc},
    {"draw_handler_remove",
     static_cast<PyCFunction>(pyrna_callback_classmethod_remove),
     METH_VARARGS | METH_CLASS,
     pyrna_window_draw_remove_doc},
    {nullptr, nullptr, 0, nullptr},
};
"#;

fn edits() -> Vec<(&'static str, &'static str, String)> {
    vec![
        (
            DRAW,
            "#include \"WM_api.hh\"\n",
            "#ifdef WITH_PYTHON\n#  include \"BPY_window_draw.hh\"\n#endif\n\n#include \"WM_api.hh\"\n"
                .into(),
        ),
        (
            DRAW,
            "  wm_draw_callbacks(win);\n  wmWindowViewport(win);\n",
            "  wm_draw_callbacks(win);\n#ifdef WITH_PYTHON\n  BPY_callback_window_draw(C, win);\n#endif\n  wmWindowViewport(win);\n"
                .into(),
        ),
        (
            CALLBACK,
            "#include <Python.h>\n",
            format!("#include <Python.h>\n\n{CALLBACK_INCLUDES}"),
        ),
        (
            CALLBACK,
            "static const char *rna_capsule_id_invalid = \"RNA_HANDLE_REMOVED\";\n\n",
            format!("static const char *rna_capsule_id_invalid = \"RNA_HANDLE_REMOVED\";\n\n{NATIVE}"),
        ),
        (
            CALLBACK,
            "  /* class specific callbacks */\n",
            "  /* class specific callbacks */\n\n  if (srna == RNA_Window) {\n    return window_draw_add(args);\n  }\n"
                .into(),
        ),
        (
            CALLBACK,
            "  py_handle = PyTuple_GET_ITEM(args, 1);\n  handle = PyCapsule_GetPointer(py_handle, rna_capsule_id);\n",
            "  if (srna == RNA_Window) {\n    return window_draw_remove(args);\n  }\n  py_handle = PyTuple_GET_ITEM(args, 1);\n  handle = PyCapsule_GetPointer(py_handle, rna_capsule_id);\n"
                .into(),
        ),
        (
            CALLBACK,
            "void BPY_callback_wm_free(wmWindowManager *wm)\n{\n",
            concat!(
                "void BPY_callback_wm_free(wmWindowManager *wm)\n{\n",
                "  if (Py_IsInitialized() && !Py_IsFinalizing()) {\n",
                "    PyGILState_STATE gilstate = PyGILState_Ensure();\n",
                "    window_draw_clear();\n",
                "    PyGILState_Release(gilstate);\n",
                "  }\n",
            )
            .into(),
        ),
        (
            CAPI,
            "static PyMethodDef pyrna_window_methods[] = {\n    {nullptr, nullptr, 0, nullptr}, /* #BPY_rna_window_screenshot_method_def */\n    {nullptr, nullptr, 0, nullptr},\n};\n",
            WINDOW_METHODS.into(),
        ),
        (
            CAPI,
            "  ARRAY_SET_ITEMS(pyrna_window_methods, BPY_rna_window_screenshot_method_def);\n  BLI_STATIC_ASSERT(ARRAY_SIZE(pyrna_window_methods) == 2, \"Unexpected number of methods\")\n",
            "  pyrna_window_methods[0] = BPY_rna_window_screenshot_method_def;\n  BLI_STATIC_ASSERT(ARRAY_SIZE(pyrna_window_methods) == 4, \"Unexpected number of methods\")\n"
                .into(),
        ),
    ]
}

fn marker_for(name: &str) -> &'static str {
    match name {
        DRAW => "BPY_window_draw.hh",
        CALLBACK => "window_draw_records",
        CAPI => "pyrna_window_draw_add_doc",
        _ => "",
    }
}

fn regular(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!("not a regular source: {}", path.display()));
    }
    Ok(())
}

/// Validate the complete four-path plan before writing any file.
///
/// Anchor/header mismatches never write partial output. Returns changed paths
/// relative to `root`.
fn apply(root: &Path, check: bool) -> Result<Vec<&'static str>, String> {
    let all_edits = edits();
    let mut pending_writes: Vec<(&'static str, String)> = Vec::new();
    for name in SOURCE_INPUTS {
        let path = root.join(name);
        regular(&path)?;
        let original = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut text = original.clone();
        let file_edits: Vec<(&str, &str)> = all_edits
            .iter()
            .filter(|(file, _, _)| *file == name)
            .map(|(_, old, new)| (*old, new.as_str()))
            .collect();
        let marker = marker_for(name);
        let installed =
            original.contains(marker) || file_edits.iter().any(|(_, new)| original.contains(*new));
        for (old, new) in file_edits {
            let valid = if installed {
                text.matches(new).count() == 1
                    && text.matches(old).count() == new.matches(old).count()
            } else {
                text.matches(old).count() == 1
            };
            if !valid {
                let first_line = old.lines().next().unwrap_or("");
                return Err(format!(
                    "window-overlay patch anchor mismatch (installed provenance requires the current window-overlay patch in source): {name}: {first_line}"
                ));
            }
            if !installed {
                text = text.replacen(old, new, 1);
            }
        }
        if text != original {
            pending_writes.push((name, text));
        }
    }

    let header = root.join(HEADER);
    let header_parent = header
        .parent()
        .ok_or_else(|| format!("window-overlay header parent missing: {}", header.display()))?;
    if !header_parent.is_dir() {
        return Err(format!(
            "window-overlay header parent missing: {}",
            header_parent.display()
        ));
    }
    let header_exists = fs::symlink_metadata(&header).is_ok();
    if header_exists {
        regular(&header)?;
        let existing =
            fs::read_to_string(&header).map_err(|e| format!("{}: {e}", header.display()))?;
        if existing != HEADER_TEXT {
            return Err(format!(
                "window-overlay header mismatch (installed provenance requires the current window-overlay header): {HEADER}"
            ));
        }
    } else {
        pending_writes.push((HEADER, HEADER_TEXT.into()));
    }

    if check {
        if let Some((first_source, _)) = pending_writes.iter().find(|(name, _)| *name != HEADER) {
            return Err(format!(
                "installed provenance requires the current window-overlay patch in source: {first_source}"
            ));
        }
        if !header_exists {
            return Err(format!(
                "installed provenance requires the current window-overlay header: {HEADER}"
            ));
        }
        return Ok(Vec::new());
    }

    let mut changed = Vec::with_capacity(pending_writes.len());
    for (name, content) in pending_writes {
        let path = root.join(name);
        fs::write(&path, content).map_err(|e| format!("{}: {e}", path.display()))?;
        changed.push(name);
    }
    Ok(changed)
}

fn parse_args(args: &[String]) -> Result<(PathBuf, bool), String> {
    let mut source: Option<PathBuf> = None;
    let mut check = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--source" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --source".to_string())?;
                if source.is_some() {
                    return Err("duplicate source argument".to_string());
                }
                source = Some(PathBuf::from(value));
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown argument: {other}"));
            }
            other => {
                if source.is_some() {
                    return Err(format!("unexpected argument: {other}"));
                }
                source = Some(PathBuf::from(other));
            }
        }
    }
    let root = source
        .ok_or_else(|| "usage: apply_window_overlay SOURCE/source/blender [--check]".to_string())?;
    Ok((root, check))
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let (root, check) = match parse_args(&args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    };
    match apply(&root, check) {
        Ok(changed) => {
            for name in changed {
                println!("patched: {name}");
            }
        }
        Err(err) => {
            eprintln!("window-overlay: {err}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let path = env::temp_dir().join(format!(
                "{prefix}-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // Independent excerpts from the inspected Blender source, not edits().
    const DRAW_FIXTURE: &str = r#"#include "WM_api.hh"
namespace blender {
void wm_draw_window_onscreen(bContext *C, wmWindow *win, int view)
{
  /* After area regions so we can do area 'overlay' drawing. */
  ui::theme::theme_set(0, 0);
  ED_screen_draw_edges(win);

  /* Needs zero offset here or it looks blurry. #128112. */
  wmWindowViewport_ex(win, 0.0f);

  wm_draw_callbacks(win);
  wmWindowViewport(win);

  /* Blend in floating regions (menus). */
  for (ARegion &region : screen->regionbase) {
    if (!region.runtime->visible) {
      continue;
    }
    wm_draw_region_blend(&region, 0, true);
  }
}
}
"#;

    const CALLBACK_FIXTURE: &str = r#"#include <Python.h>
namespace blender {
static const char *rna_capsule_id = "RNA_HANDLE";
static const char *rna_capsule_id_invalid = "RNA_HANDLE_REMOVED";

PyObject *pyrna_callback_classmethod_add(PyObject *self, PyObject *args)
{
  /* class specific callbacks */
  if (srna == RNA_WindowManager) {
    handle = WM_paint_cursor_activate(space, region, nullptr, cb_wm_cursor_draw, args);
  }
  else if (RNA_struct_is_a(srna, RNA_Space)) {
    handle = ED_region_draw_cb_activate(art, cb_region_draw, args, event);
  }
}
PyObject *pyrna_callback_classmethod_remove(PyObject *self, PyObject *args)
{
  py_handle = PyTuple_GET_ITEM(args, 1);
  handle = PyCapsule_GetPointer(py_handle, rna_capsule_id);
  if (handle == nullptr) {
    return nullptr;
  }
}
void BPY_callback_wm_free(wmWindowManager *wm)
{
  WM_paint_cursor_remove_by_type(
      wm, reinterpret_cast<void *>(cb_wm_cursor_draw), cb_customdata_free);
}
}
"#;

    const CAPI_FIXTURE: &str = r#"static PyMethodDef pyrna_window_methods[] = {
    {nullptr, nullptr, 0, nullptr}, /* #BPY_rna_window_screenshot_method_def */
    {nullptr, nullptr, 0, nullptr},
};
void init()
{
  /* Window */
  ARRAY_SET_ITEMS(pyrna_window_methods, BPY_rna_window_screenshot_method_def);
  BLI_STATIC_ASSERT(ARRAY_SIZE(pyrna_window_methods) == 2, "Unexpected number of methods")
  pyrna_struct_type_extend_capi(RNA_Window, pyrna_window_methods, nullptr);
}
"#;

    fn write_default_fixture(root: &Path) {
        for (name, text) in [
            (DRAW, DRAW_FIXTURE),
            (CALLBACK, CALLBACK_FIXTURE),
            (CAPI, CAPI_FIXTURE),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        }
    }

    fn collect_files(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                collect_files(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }

    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        collect_files(root, root, &mut out);
        out
    }

    fn check_glue(texts: &BTreeMap<&'static str, String>) -> Result<(), String> {
        let draw = &texts[DRAW];
        let edges = draw
            .find("ED_screen_draw_edges(win)")
            .ok_or("missing ED_screen_draw_edges")?;
        let wm_cb = draw
            .find("wm_draw_callbacks(win)")
            .ok_or("missing wm_draw_callbacks")?;
        let win_draw = draw
            .find("BPY_callback_window_draw(C, win)")
            .ok_or("missing BPY_callback_window_draw")?;
        let menus = draw
            .find("/* Blend in floating regions (menus). */")
            .ok_or("missing floating menus comment")?;
        if !(edges < wm_cb && wm_cb < win_draw && win_draw < menus) {
            return Err("draw ordering violated".into());
        }
        if !draw.contains("#ifdef WITH_PYTHON\n  BPY_callback_window_draw(C, win);\n#endif") {
            return Err("missing WITH_PYTHON guard".into());
        }

        let cb = &texts[CALLBACK];
        let free_pos = cb
            .find("void BPY_callback_wm_free(")
            .ok_or("missing BPY_callback_wm_free")?;
        let cleanup = &cb[free_pos..];
        let gil_ensure = cleanup
            .find("PyGILState_Ensure()")
            .ok_or("missing PyGILState_Ensure")?;
        let clear = cleanup
            .find("window_draw_clear();")
            .ok_or("missing window_draw_clear")?;
        let gil_release = cleanup
            .find("PyGILState_Release(gilstate)")
            .ok_or("missing PyGILState_Release")?;
        if !(gil_ensure < clear && clear < gil_release) {
            return Err("cleanup GIL ordering violated".into());
        }
        if !cb.contains("return window_draw_add(args);") {
            return Err("missing window_draw_add route".into());
        }
        let remove_pos = cb
            .find("PyObject *pyrna_callback_classmethod_remove(")
            .ok_or("missing remove fn")?;
        let remove = &cb[remove_pos..];
        let win_remove = remove
            .find("return window_draw_remove(args);")
            .ok_or("missing window_draw_remove route")?;
        let rna_id = remove
            .find("rna_capsule_id)")
            .ok_or("missing rna_capsule_id")?;
        if !(win_remove < rna_id) {
            return Err("remove route ordering violated".into());
        }

        let capi = &texts[CAPI];
        if capi.matches("METH_VARARGS | METH_CLASS").count() < 2 {
            return Err("expected at least 2 classmethod entries".into());
        }
        if !capi.contains("ARRAY_SIZE(pyrna_window_methods) == 4") {
            return Err("missing ARRAY_SIZE == 4 assertion".into());
        }
        if !capi.contains("pyrna_window_methods[0] = BPY_rna_window_screenshot_method_def;") {
            return Err("missing explicit index-0 assignment".into());
        }
        if capi.contains("ARRAY_SET_ITEMS(pyrna_window_methods") {
            return Err("stale ARRAY_SET_ITEMS remains".into());
        }

        let header = &texts[HEADER];
        if header.matches("void BPY_callback_window_draw(").count() != 1 {
            return Err("header must declare BPY_callback_window_draw once".into());
        }
        if header.contains("Python.h") {
            return Err("header must not include Python.h".into());
        }
        Ok(())
    }

    // Real CPython reference counting/capsules/exceptions; mock only Blender and GPU.
    // The state model is deliberately non-default on entry, with stale context
    // overrides, so omissions cannot accidentally pass by restoring zero to zero.
    const STUBS: &str = r#"
#include <Python.h>
#include <algorithm>
#include <atomic>
#include <cassert>
#include <cstring>
#include <vector>
#include <thread>

static const auto main_thread = std::this_thread::get_id();
static bool BLI_thread_is_main() { return std::this_thread::get_id() == main_thread; }
static int allocations = 0;
template<class T> T *MEM_new(const char *) { ++allocations; return new T; }
template<class T> void MEM_delete(T *p) { --allocations; delete p; }
struct Scene {};
struct bScreen {};
struct ScrArea {};
struct ARegion {};
struct bContextStore {};
struct wmWindow { Scene scene; bScreen screen; int width = 1600, height = 900; };
struct bContext_PyState { void *a; void *b; };
struct bContext {
  wmWindow *win; bScreen *screen; Scene *scene; ScrArea *area; ARegion *region;
  void *py; void *orig; const bContextStore *store;
};
static int gil_sets = 0, gil_clears = 0;
static void bpy_context_set(bContext *, PyGILState_STATE *g) { ++gil_sets; *g=PyGILState_Ensure(); }
static void bpy_context_clear(bContext *, PyGILState_STATE *g) { ++gil_clears; PyGILState_Release(*g); }
static void CTX_py_state_push(bContext *c, bContext_PyState *s, void *v) {
  s->a=c->py; s->b=c->orig; c->py=c->orig=v;
}
static void CTX_py_state_pop(bContext *c, bContext_PyState *s) { c->py=s->a; c->orig=s->b; }
static const bContextStore *CTX_store_get(bContext *c) { return c->store; }
static void CTX_store_set(bContext *c, const bContextStore *v) { c->store=v; }
static wmWindow *CTX_wm_window(bContext *c) { return c->win; }
static bScreen *CTX_wm_screen(bContext *c) { return c->screen; }
static ScrArea *CTX_wm_area(bContext *c) { return c->area; }
static ARegion *CTX_wm_region(bContext *c) { return c->region; }
static Scene *CTX_data_scene(bContext *c) { return c->scene; }
static void CTX_wm_window_set(bContext *c, wmWindow *w) {
  c->win=w; c->scene=&w->scene; c->screen=&w->screen; c->area=nullptr; c->region=nullptr;
}
static void CTX_wm_screen_set(bContext *c, bScreen *s) { c->screen=s; c->area=nullptr; c->region=nullptr; }
static void CTX_wm_area_set(bContext *c, ScrArea *a) { c->area=a; c->region=nullptr; }
static void CTX_wm_region_set(bContext *c, ARegion *r) { c->region=r; }
static void CTX_data_scene_set(bContext *c, Scene *s) { c->scene=s; }
using GPUBlend=int; using GPUDepthTest=int; using GPUWriteMask=int;
using GPUFaceCullTest=int; using GPUStencilTest=int;
constexpr int GPU_BLEND_ALPHA=1, GPU_DEPTH_NONE=0, GPU_WRITE_COLOR=15;
constexpr int GPU_CULL_NONE=0, GPU_STENCIL_NONE=0;
namespace gpu { struct Shader {}; }
static gpu::Shader old_shader, other_shader;
struct GPUState {
  int blend=7, depth=2, mask=31, cull=2, stencil=3;
  gpu::Shader *shader=&old_shader;
  int viewport[4]={3,4,640,480}, scissor[4]={5,6,700,500};
  bool scissor_test=false;
  int matrix=91, projection=92;
};
static GPUState gpu_state;
static std::vector<int> matrices, projections;
static GPUBlend GPU_blend_get() { return gpu_state.blend; }
static GPUDepthTest GPU_depth_test_get() { return gpu_state.depth; }
static GPUWriteMask GPU_write_mask_get() { return gpu_state.mask; }
static GPUFaceCullTest GPU_face_culling_get() { return gpu_state.cull; }
static GPUStencilTest GPU_stencil_test_get() { return gpu_state.stencil; }
static gpu::Shader *GPU_shader_get_bound() { return gpu_state.shader; }
static void GPU_blend(int v) { gpu_state.blend=v; }
static void GPU_depth_test(int v) { gpu_state.depth=v; }
static void GPU_write_mask(int v) { gpu_state.mask=v; }
static void GPU_face_culling(int v) { gpu_state.cull=v; }
static void GPU_stencil_test(int v) { gpu_state.stencil=v; }
static void GPU_shader_unbind() { gpu_state.shader=nullptr; }
static void GPU_shader_bind(gpu::Shader *s) { gpu_state.shader=s; }
static void GPU_viewport_size_get_i(int *v) { std::copy_n(gpu_state.viewport,4,v); }
static void GPU_scissor_get(int *v) { std::copy_n(gpu_state.scissor,4,v); }
static void GPU_viewport(int x,int y,int w,int h) {
  int v[]={x,y,w,h}; std::copy_n(v,4,gpu_state.viewport);
}
static void GPU_scissor(int x,int y,int w,int h) {
  int v[]={x,y,w,h}; std::copy_n(v,4,gpu_state.scissor);
}
static void GPU_scissor_test(bool v) { gpu_state.scissor_test=v; }
static void GPU_matrix_push() { matrices.push_back(gpu_state.matrix); }
static void GPU_matrix_push_projection() { projections.push_back(gpu_state.projection); }
static void GPU_matrix_pop() { gpu_state.matrix=matrices.back(); matrices.pop_back(); }
static void GPU_matrix_pop_projection() { gpu_state.projection=projections.back(); projections.pop_back(); }
static void wmWindowViewport_ex(wmWindow *w, float offset) {
  assert(offset==0); GPU_viewport(0,0,w->width,w->height); GPU_scissor(0,0,w->width,w->height);
  gpu_state.matrix=0; gpu_state.projection=1;
}
"#;

    const HARNESS: &str = r#"
static wmWindow old_window, drawing_window;
static ScrArea old_area; static ARegion old_region;
static Scene old_scene; static bScreen old_screen; static bContextStore old_store;
static int py_override;
static bContext ctx{&old_window,&old_screen,&old_scene,&old_area,&old_region,
                    &py_override,&old_store,&old_store};
static PyObject *fixture_draw(PyObject *, PyObject *) {
  const GPUState before=gpu_state;
  const bContext previous=ctx;
  BPY_callback_window_draw(&ctx, &drawing_window);
  const bool same = gpu_state.blend==before.blend && gpu_state.depth==before.depth &&
    gpu_state.mask==before.mask && gpu_state.cull==before.cull && gpu_state.stencil==before.stencil &&
    gpu_state.shader==before.shader && gpu_state.scissor_test==before.scissor_test &&
    gpu_state.matrix==before.matrix && gpu_state.projection==before.projection &&
    std::equal(before.viewport,before.viewport+4,gpu_state.viewport) &&
    std::equal(before.scissor,before.scissor+4,gpu_state.scissor) &&
    ctx.win==previous.win && ctx.screen==previous.screen && ctx.scene==previous.scene &&
    ctx.area==previous.area && ctx.region==previous.region && ctx.py==previous.py &&
    ctx.orig==previous.orig && ctx.store==previous.store;
  return PyBool_FromLong(same);
}
static PyObject *fixture_baseline(PyObject *, PyObject *) {
  const bool ok=ctx.win==&drawing_window && ctx.screen==&drawing_window.screen &&
    ctx.scene==&drawing_window.scene && ctx.area==nullptr && ctx.region==nullptr &&
    ctx.py==nullptr && ctx.orig==nullptr && ctx.store==nullptr &&
    gpu_state.blend==1 && gpu_state.depth==0 && gpu_state.mask==15 && gpu_state.cull==0 &&
    gpu_state.stencil==0 && gpu_state.shader==nullptr && !gpu_state.scissor_test &&
    gpu_state.viewport[0]==0 && gpu_state.viewport[1]==0 && gpu_state.viewport[2]==1600 &&
    gpu_state.viewport[3]==900 && gpu_state.matrix==0 && gpu_state.projection==1;
  return PyBool_FromLong(ok);
}
static PyObject *fixture_damage(PyObject *, PyObject *) {
  gpu_state.blend=90; gpu_state.depth=91; gpu_state.mask=0; gpu_state.cull=5; gpu_state.stencil=6;
  gpu_state.shader=&other_shader; gpu_state.scissor_test=true;
  GPU_viewport(1,2,3,4); GPU_scissor(6,7,8,9); gpu_state.matrix=100; gpu_state.projection=101;
  Py_RETURN_NONE;
}
static PyObject *fixture_clear(PyObject *, PyObject *) { window_draw_clear(); Py_RETURN_NONE; }
static PyObject *fixture_counts(PyObject *, PyObject *) {
  return Py_BuildValue("iiii", allocations, int(window_draw_count.load()), gil_sets, gil_clears);
}
static PyObject *fixture_foreign(PyObject *, PyObject *) {
  return PyCapsule_New(&old_window,"RNA_HANDLE",nullptr);
}
static PyObject *fixture_add(PyObject *, PyObject *args) { return window_draw_add(args); }
static PyObject *fixture_remove(PyObject *, PyObject *args) { return window_draw_remove(args); }
static PyMethodDef methods[]={
  {"add",fixture_add,METH_VARARGS,nullptr}, {"remove",fixture_remove,METH_VARARGS,nullptr},
  {"draw",fixture_draw,METH_NOARGS,nullptr}, {"baseline",fixture_baseline,METH_NOARGS,nullptr},
  {"damage",fixture_damage,METH_NOARGS,nullptr}, {"clear",fixture_clear,METH_NOARGS,nullptr},
  {"counts",fixture_counts,METH_NOARGS,nullptr}, {"foreign",fixture_foreign,METH_NOARGS,nullptr},
  {nullptr,nullptr,0,nullptr}};
static PyModuleDef module={PyModuleDef_HEAD_INIT,"_overlay_fixture",nullptr,-1,methods,
                          nullptr,nullptr,nullptr,nullptr};
PyMODINIT_FUNC PyInit__overlay_fixture() { return PyModule_Create(&module); }
"#;

    const SCENARIOS: &str = r#"
import gc, threading, weakref
import _overlay_fixture as m

def add(cb, args=()): return m.add(None, cb, args, 'POST_PIXEL')
def remove(h): return m.remove(None, h)
def raises(kind, fn):
    try: fn()
    except kind: pass
    else: raise AssertionError(f'expected {kind.__name__}')

a, n, sets, clears = m.counts()
assert (a,n)==(0,0) and m.draw()
assert m.counts()==(a,n,sets,clears), 'empty path acquired GIL'
raises(TypeError, lambda: add(42))
raises(TypeError, lambda: add(lambda:None, []))
raises(ValueError, lambda: m.add(None, lambda:None, (), 'POST_VIEW'))
raises(TypeError, lambda: m.add(None, lambda:None, ()))
raises(ValueError, lambda: remove(m.foreign()))
raises(ValueError, lambda: remove(None))
seen=[]
def good(value):
    assert m.baseline(), 'callback context/GPU baseline'
    seen.append(value)
h=add(good,(7,))
assert m.draw() and seen==[7]
remove(h); remove(h)
assert m.draw() and seen==[7] and m.counts()[1]==0
raises(TypeError, lambda: m.remove(None,h,42))
del h
assert m.counts()[0]==0

# Capsule destruction owns unregister; the registry must not retain the capsule.
class Callback:
    def __call__(self): pass
cb=Callback(); ref=weakref.ref(cb); h=add(cb); del cb
assert ref() is not None
del h; gc.collect()
assert ref() is None and m.counts()[:2]==(0,0), 'orphan callback'

# Removing self and a pending callback; adding a new one waits one composition.
handles={}
def first():
    assert m.baseline()
    seen.append('first')
    remove(handles['first']); remove(handles['later'])
    handles['new']=add(good,('new',))
handles['first']=add(first); handles['later']=add(good,('removed',))
assert m.draw() and seen[-1]=='first' and 'removed' not in seen
assert m.draw() and seen[-1]=='new'
handles.clear(); gc.collect()
assert m.counts()[:2]==(0,0)

# Dropping the last pending capsule during dispatch must cancel it too.
handles['dropper']=add(lambda: handles.pop('victim'))
handles['victim']=add(good,('victim',))
assert m.draw() and 'victim' not in seen
handles.clear(); gc.collect()
assert m.counts()[:2]==(0,0)

# Exception must not skip restoration or later handlers; SystemExit must not exit.
def broken():
    assert m.baseline()
    m.damage()
    raise RuntimeError('fixture draw failure')
def exits():
    m.damage()
    raise SystemExit(17)
handles['bad']=add(broken); handles['exit']=add(exits); handles['good']=add(good,('after-error',))
assert m.draw(), 'GPU/context not restored after exception'
assert seen[-1]=='after-error'
handles.clear(); gc.collect()
assert m.counts()[:2]==(0,0)

# Nested capture cannot recursively run callbacks.
def nested():
    seen.append('nested')
    assert m.draw()
h=add(nested)
assert m.draw() and seen.count('nested')==1
remove(h); del h

# WM clear during dispatch invalidates every pending record, including self.
handles['clear']=add(m.clear); handles['pending']=add(good,('cleared',))
assert m.draw() and 'cleared' not in seen and m.counts()[1]==0
for h in handles.values(): remove(h)
del h; handles.clear(); gc.collect()
assert m.counts()[:2]==(0,0)

# Cleanup decrefs may drop other capsules and attempt registration reentrantly.
handles={}
errors=[]
class CleanupCallback:
    def __call__(self): pass
    def __del__(self):
        try:
            handles.pop('other',None)
            raises(RuntimeError, lambda: add(lambda:None))
        except BaseException as error:
            errors.append(error)
handles['cleanup']=add(CleanupCallback()); handles['other']=add(lambda:None)
m.clear(); handles.clear(); gc.collect()
assert not errors, errors
assert m.counts()[:2]==(0,0)

# Capsule GC can happen on a Python worker: count fast-path is atomic, list is GIL-held.
handles['thread']=add(lambda:None)
errors=[]
def worker():
    try:
        raises(RuntimeError, lambda: add(lambda:None))
        raises(RuntimeError, lambda: remove(handles['thread']))
        handles.pop('thread')
    except BaseException as error:
        errors.append(error)
t=threading.Thread(target=worker); t.start(); t.join()
assert not errors, errors
assert m.counts()[:2]==(0,0)
assert m.counts()[2]==m.counts()[3], 'unbalanced Python context/GIL'
print('CPU lifecycle scenarios passed (mock GPU/context; not GPU validation)')
"#;

    fn repo_root() -> PathBuf {
        // When compiled from the repo root via `rustc --test blender_patches/apply_window_overlay.rs`,
        // current_dir() is the repo root.
        env::current_dir().unwrap()
    }

    fn find_cpython_dev() -> Option<(PathBuf, PathBuf)> {
        if !Command::new("c++")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return None;
        }
        // Check active python3 first (must be >= 3.13 with Python.h).
        if let Ok(out) = Command::new("python3")
            .args([
                "-c",
                "import sys, sysconfig; assert sys.version_info >= (3, 13); print(sys.executable); print(sysconfig.get_path('include'))",
            ])
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut lines = text.lines();
            if let (Some(exe), Some(inc)) = (lines.next(), lines.next()) {
                let inc_path = PathBuf::from(inc.trim());
                if inc_path.join("Python.h").exists() {
                    return Some((PathBuf::from(exe.trim()), inc_path));
                }
            }
        }
        let root = repo_root();
        let home = root.join("tools/blender-5.2.2-linux-x64/5.2/python");
        let executable = home.join("bin/python3.13");
        let mut include = home.join("include/python3.13");
        if !include.join("Python.h").exists() {
            include = root.join("tools/blender-src/lib/linux_x64/python/include/python3.13");
        }
        if executable.exists() && include.join("Python.h").exists() {
            return Some((executable, include));
        }
        None
    }

    fn compile_and_run_payload(payload: &str, executable: &Path, include: &Path) -> Output {
        let tmp = TempDir::new("narwhal-overlay-cpu");
        let source = tmp.0.join("payload.cc");
        let binary = tmp.0.join("_overlay_fixture.so");
        fs::write(&source, format!("{STUBS}{payload}{HARNESS}")).unwrap();
        let compile = Command::new("c++")
            .args([
                "-std=c++17",
                "-shared",
                "-fPIC",
                "-pthread",
                "-Wall",
                "-Wextra",
                "-Werror",
            ])
            .arg(format!("-I{}", include.display()))
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .expect("failed to execute c++");
        assert!(
            compile.status.success(),
            "CPU fixture compile failed:\n{}{}",
            String::from_utf8_lossy(&compile.stdout),
            String::from_utf8_lossy(&compile.stderr)
        );
        Command::new(executable)
            .args(["-B", "-c", SCENARIOS])
            .current_dir(&tmp.0)
            .output()
            .expect("failed to execute python scenario runner")
    }

    #[test]
    fn apply_exact_paths_glue_and_idempotence() {
        let tmp = TempDir::new("narwhal-overlay-idem");
        write_default_fixture(&tmp.0);
        let sibling = tmp.0.join("editors/screen/screen_edit.cc");
        fs::create_dir_all(sibling.parent().unwrap()).unwrap();
        fs::write(&sibling, "// sibling status37 must remain untouched\n").unwrap();

        assert!(apply(&tmp.0, true).is_err());
        assert_eq!(apply(&tmp.0, false).unwrap(), NATIVE_INPUTS.to_vec());
        let before = snapshot(&tmp.0);
        let texts: BTreeMap<&'static str, String> = NATIVE_INPUTS
            .iter()
            .map(|&n| (n, fs::read_to_string(tmp.0.join(n)).unwrap()))
            .collect();
        check_glue(&texts).unwrap();

        assert!(apply(&tmp.0, true).unwrap().is_empty());
        assert!(apply(&tmp.0, false).unwrap().is_empty());
        assert_eq!(snapshot(&tmp.0), before);
        assert_eq!(
            fs::read_to_string(&sibling).unwrap(),
            "// sibling status37 must remain untouched\n"
        );
    }

    #[test]
    fn all_anchor_failures_are_prewrite() {
        for (name, old, _) in edits() {
            for duplicate in [false, true] {
                let replacement = if duplicate {
                    format!("{old}{old}")
                } else {
                    "/* missing anchor */\n".to_string()
                };
                let tmp = TempDir::new("narwhal-overlay-anchor");
                write_default_fixture(&tmp.0);
                let path = tmp.0.join(name);
                let broken = fs::read_to_string(&path)
                    .unwrap()
                    .replacen(old, &replacement, 1);
                fs::write(&path, broken).unwrap();
                let before = snapshot(&tmp.0);
                assert!(
                    apply(&tmp.0, false).is_err(),
                    "anchor failure not rejected: {name} dup={duplicate}"
                );
                assert_eq!(snapshot(&tmp.0), before);
            }
        }
    }

    #[test]
    fn conflicting_header_is_prewrite() {
        let tmp = TempDir::new("narwhal-overlay-hdr");
        write_default_fixture(&tmp.0);
        let header = tmp.0.join(HEADER);
        fs::write(&header, "// someone else owns this\n").unwrap();
        let before = snapshot(&tmp.0);
        let err = apply(&tmp.0, false).unwrap_err();
        assert!(
            err.contains("header mismatch"),
            "expected header mismatch, got: {err}"
        );
        assert_eq!(snapshot(&tmp.0), before);
    }

    #[test]
    fn damaged_installed_blocks_rejected_without_writes() {
        let tmp = TempDir::new("narwhal-overlay-dmg");
        write_default_fixture(&tmp.0);
        apply(&tmp.0, false).unwrap();
        let originals = snapshot(&tmp.0);

        for (name, _, new) in edits() {
            for (rel, contents) in &originals {
                fs::write(tmp.0.join(rel), contents).unwrap();
            }
            let path = tmp.0.join(name);
            let damaged = new.replacen('\n', "\n/* damage */\n", 1);
            let updated = fs::read_to_string(&path)
                .unwrap()
                .replacen(&new, &damaged, 1);
            fs::write(&path, updated).unwrap();
            let before = snapshot(&tmp.0);
            assert!(
                apply(&tmp.0, false).is_err(),
                "damaged installed block not rejected: {name}"
            );
            assert_eq!(snapshot(&tmp.0), before);
        }
    }

    #[test]
    fn source_glue_mutations_go_red() {
        let tmp = TempDir::new("narwhal-overlay-glue");
        write_default_fixture(&tmp.0);
        apply(&tmp.0, false).unwrap();
        let texts: BTreeMap<&'static str, String> = NATIVE_INPUTS
            .iter()
            .map(|&n| (n, fs::read_to_string(tmp.0.join(n)).unwrap()))
            .collect();
        check_glue(&texts).unwrap();

        let mutations = [
            (DRAW, "  BPY_callback_window_draw(C, win);\n", ""),
            (CALLBACK, "    window_draw_clear();", "    /* no cleanup */"),
            (
                CALLBACK,
                "    return window_draw_remove(args);",
                "    /* wrong capsule route */",
            ),
            (
                CAPI,
                "ARRAY_SIZE(pyrna_window_methods) == 4",
                "ARRAY_SIZE(pyrna_window_methods) == 2",
            ),
        ];
        for (name, old, new) in mutations {
            let mut broken = texts.clone();
            let entry = broken.get_mut(name).unwrap();
            *entry = entry.replacen(old, new, 1);
            assert!(
                check_glue(&broken).is_err(),
                "glue mutation escaped check: {old}"
            );
        }

        let mut reordered = texts.clone();
        let draw_entry = reordered.get_mut(DRAW).unwrap();
        *draw_entry = draw_entry.replacen("  BPY_callback_window_draw(C, win);\n", "", 1);
        *draw_entry = draw_entry.replacen(
            "  ED_screen_draw_edges(win);",
            "  BPY_callback_window_draw(C, win);\n  ED_screen_draw_edges(win);",
            1,
        );
        assert!(check_glue(&reordered).is_err());
        check_glue(&texts).unwrap();
    }

    #[test]
    fn real_native_inputs_on_temporary_copy_only() {
        let src = repo_root().join("tools/blender-src/source/blender");
        if !SOURCE_INPUTS.iter().all(|n| src.join(n).exists()) {
            return;
        }
        let originals: BTreeMap<&'static str, Vec<u8>> = SOURCE_INPUTS
            .iter()
            .map(|&n| (n, fs::read(src.join(n)).unwrap()))
            .collect();
        let tmp = TempDir::new("narwhal-overlay-real");
        for (&n, bytes) in &originals {
            let dst = tmp.0.join(n);
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::write(&dst, bytes).unwrap();
        }
        let real_header = src.join(HEADER);
        if real_header.exists() {
            fs::write(tmp.0.join(HEADER), fs::read(&real_header).unwrap()).unwrap();
        }
        apply(&tmp.0, false).unwrap();
        let texts: BTreeMap<&'static str, String> = NATIVE_INPUTS
            .iter()
            .map(|&n| (n, fs::read_to_string(tmp.0.join(n)).unwrap()))
            .collect();
        check_glue(&texts).unwrap();
        assert!(apply(&tmp.0, false).unwrap().is_empty());
        for (&n, bytes) in &originals {
            assert_eq!(fs::read(src.join(n)).unwrap(), *bytes);
        }
    }

    #[test]
    fn no_teardown_python_entry() {
        let dispatch_pos = NATIVE
            .find("void BPY_callback_window_draw(")
            .expect("missing dispatch function");
        let dispatch = &NATIVE[dispatch_pos..];
        let gil_pos = dispatch
            .find("bpy_context_set(C, &gilstate)")
            .expect("missing bpy_context_set");
        for guard in [
            "!BLI_thread_is_main()",
            "!Py_IsInitialized()",
            "Py_IsFinalizing()",
            "window_draw_count.load() == 0",
            "window_draw_dispatching",
        ] {
            let pos = dispatch.find(guard).expect("missing teardown guard");
            assert!(pos < gil_pos, "guard must precede GIL entry: {guard}");
        }
        assert!(NATIVE.contains("std::atomic<size_t>"));
        assert!(!NATIVE.contains("GPU_framebuffer_bind("));
        let all_new: String = edits().into_iter().map(|(_, _, new)| new).collect();
        assert!(!all_new.contains("BKE_CB_EVT"));
    }

    #[test]
    fn cli_arg_parsing_and_check_mode() {
        let tmp = TempDir::new("narwhal-overlay-cli");
        write_default_fixture(&tmp.0);
        let root_str = tmp.0.to_string_lossy().into_owned();

        assert!(parse_args(&[]).is_err());
        assert!(parse_args(&["--unknown".into()]).is_err());
        assert!(parse_args(&["--source".into()]).is_err());
        assert_eq!(
            parse_args(&[root_str.clone()]).unwrap(),
            (tmp.0.clone(), false)
        );
        assert_eq!(
            parse_args(&["--source".into(), root_str.clone()]).unwrap(),
            (tmp.0.clone(), false)
        );
        assert_eq!(
            parse_args(&[root_str, "--check".into()]).unwrap(),
            (tmp.0.clone(), true)
        );

        let before = snapshot(&tmp.0);
        assert!(apply(&tmp.0, true).is_err());
        assert_eq!(snapshot(&tmp.0), before);

        assert_eq!(apply(&tmp.0, false).unwrap(), NATIVE_INPUTS.to_vec());
        assert!(apply(&tmp.0, true).unwrap().is_empty());

        // Missing header refused in --check without creating it.
        fs::remove_file(tmp.0.join(HEADER)).unwrap();
        let err = apply(&tmp.0, true).unwrap_err();
        assert!(err.contains("requires the current window-overlay header"));
        assert!(!tmp.0.join(HEADER).exists());
    }

    #[test]
    fn lifecycle_context_gpu_state_and_errors() {
        let Some((executable, include)) = find_cpython_dev() else {
            eprintln!(
                "skipping CPU CPython extension test: c++ or CPython >=3.13 headers unavailable"
            );
            return;
        };
        let out = compile_and_run_payload(NATIVE, &executable, &include);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "stdout={stdout}\nstderr={stderr}");
        assert!(
            stdout.contains("CPU lifecycle scenarios passed"),
            "{stdout}"
        );
        assert!(
            stderr.contains("RuntimeError: fixture draw failure"),
            "{stderr}"
        );
        assert!(
            stderr.contains("RuntimeError: SystemExit in Window draw callback"),
            "{stderr}"
        );
    }

    #[test]
    fn native_mutations_go_red_then_restored_green() {
        let Some((executable, include)) = find_cpython_dev() else {
            eprintln!(
                "skipping CPU CPython mutation test: c++ or CPython >=3.13 headers unavailable"
            );
            return;
        };
        let mutations = [
            (
                "  window_draw_detach(record);\n  window_draw_release(record);",
                "  window_draw_detach(record);\n  /* leak capsule record */",
            ),
            ("    GPU_blend(blend_);", "    GPU_blend(GPU_BLEND_ALPHA);"),
            (
                "  CTX_py_state_pop(C, &py_state);",
                "  CTX_py_state_pop(C, &py_state); CTX_store_set(C, nullptr);",
            ),
            (
                "!BLI_thread_is_main() || window_draw_clearing",
                "false || window_draw_clearing",
            ),
        ];
        for (old, new) in mutations {
            assert_eq!(NATIVE.matches(old).count(), 1, "mutation anchor: {old}");
            let out = compile_and_run_payload(&NATIVE.replacen(old, new, 1), &executable, &include);
            assert!(!out.status.success(), "mutation escaped CPU fixture: {old}");
        }
        let restored = compile_and_run_payload(NATIVE, &executable, &include);
        assert!(
            restored.status.success(),
            "restored failed:\n{}{}",
            String::from_utf8_lossy(&restored.stdout),
            String::from_utf8_lossy(&restored.stderr)
        );
    }
}
