#!/usr/bin/env python3
"""Build/provenance orchestration fixtures; Rust patchers compile, no Blender build/GUI/network.

Python is used to exercise the existing shell/Python packaging interface with
isolated source/runtime fixtures, not to implement runtime computation. Existing packaging API/fixture injection
requires Python host glue here; Rust owns the host and patch implementations.
"""
from __future__ import annotations

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
COMMIT = "d13f752e3b9c4f8c261cda552b1021f8bcc0382c"
INPUTS = (
    "blender_patches/apply_app_drawn.py",
    "blender_patches/boundary_wire_patcher.rs",
    "blender_patches/apply_deferred_first_present.py",
    "blender_patches/apply_narwhal3d_branding.py",
    "blender_patches/apply_preclose.rs",
    "blender_patches/apply_statusbar_height.rs",
    "blender_patches/apply_window_overlay.rs",
    "blender_patches/narwhal3d_app_icon.svg",
    "blender_patches/narwhal3d_window_icons.json",
)
HOST_INPUTS = (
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
    "native/host_core/tests/scheduler.rs",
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
)
CURRENT_INPUTS = tuple(sorted((*INPUTS, *HOST_INPUTS)))
CODECS = {
    "SNDFILE": "sndfile/lib/libsndfile.a",
    "FLAC": "sndfile/lib/libFLAC.a",
    "OPUS": "ffmpeg/lib/libopus.a",
    "VORBIS": "ffmpeg/lib/libvorbis.a",
    "VORBISENC": "ffmpeg/lib/libvorbisenc.a",
    "VORBISFILE": "ffmpeg/lib/libvorbisfile.a",
    "OGG": "ffmpeg/lib/libogg.a",
}
BINARY = """#!/bin/sh
# - Narwhal 3D
# Narwhal 3D quit
# NARWHAL3D_DEFER_FIRST_PRESENT
# NARWHAL3D_STATUSBAR_HEIGHT
# RNA_WINDOW_DRAW_HANDLE
# narwhal_defer_close
# NARWHAL_HOST_CORE_PILOT_V1
# NARWHAL_NATIVE_STARTUP_V1
# NARWHAL_NATIVE_PAINTER_V1
printf 'Narwhal 3D 5.2.2 fixture\\n'
"""


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# These imports invoke the real source-tools transport (including source-bound
# Cargo admission). Bound cold-cache/lock waits without replacing its results.
_subprocess_run = subprocess.run


def bounded_import_run(*args, **kwargs):
    kwargs["timeout"] = min(kwargs.get("timeout") or 30, 30)
    return _subprocess_run(*args, **kwargs)


with patch.object(subprocess, "run", bounded_import_run):
    assemble = load("provenance_assemble", ROOT / "scripts/assemble_linux_release.py")
    verify = load("provenance_verify", ROOT / "scripts/verify_linux_release.py")

STATUSBAR_RELATIVE = "editors/screen/screen_edit.cc"
STATUSBAR_ANCHORS = (
    "#include <cmath>\n#include <cstring>\n",
    "static void screen_global_statusbar_area_refresh(wmWindow *win, bScreen *screen)\n",
    "  const short size_max = 0.85f * screen_global_header_size();\n",
    "  if (area->global->cur_fixed_height != height_cur) {\n",
)
OVERLAY_HEADER = "python/BPY_window_draw.hh"
OVERLAY_INPUTS = (
    "windowmanager/intern/wm_draw.cc",
    "python/intern/bpy_rna_callback.cc",
    "python/intern/bpy_rna_types_capi.cc",
    OVERLAY_HEADER,
)
OVERLAY_ANCHORS = (
    ("windowmanager/intern/wm_draw.cc", '#include "WM_api.hh"\n'),
    ("windowmanager/intern/wm_draw.cc", '  wm_draw_callbacks(win);\n  wmWindowViewport(win);\n'),
    ("python/intern/bpy_rna_callback.cc", '#include <Python.h>\n'),
    ("python/intern/bpy_rna_callback.cc", 'static const char *rna_capsule_id_invalid = "RNA_HANDLE_REMOVED";\n\n'),
    ("python/intern/bpy_rna_callback.cc", '  /* class specific callbacks */\n'),
    ("python/intern/bpy_rna_callback.cc", '  py_handle = PyTuple_GET_ITEM(args, 1);\n  handle = PyCapsule_GetPointer(py_handle, rna_capsule_id);\n'),
    ("python/intern/bpy_rna_callback.cc", 'void BPY_callback_wm_free(wmWindowManager *wm)\n{\n'),
    ("python/intern/bpy_rna_types_capi.cc", 'static PyMethodDef pyrna_window_methods[] = {\n    {nullptr, nullptr, 0, nullptr}, /* #BPY_rna_window_screenshot_method_def */\n    {nullptr, nullptr, 0, nullptr},\n};\n'),
    ("python/intern/bpy_rna_types_capi.cc", '  ARRAY_SET_ITEMS(pyrna_window_methods, BPY_rna_window_screenshot_method_def);\n  BLI_STATIC_ASSERT(ARRAY_SIZE(pyrna_window_methods) == 2, "Unexpected number of methods")\n'),
)


def write(path, text, executable=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    if executable:
        path.chmod(0o755)


class NativeProvenanceTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="narwhal-provenance-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.script = self.root / "scripts/build_blender_linux.sh"
        self.script.parent.mkdir()
        shutil.copyfile(ROOT / "scripts/build_blender_linux.sh", self.script)
        for name in CURRENT_INPUTS:
            destination = self.root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, destination)
        # Statusbar and overlay patch application is real. Legacy patches assert that the
        # driver supplies the right source path/icon, without needing Blender.
        write(self.root / INPUTS[3], """from pathlib import Path
def apply(source, icon):
    assert Path(source).name == 'source fixture'
    assert Path(icon).name == 'narwhal3d_app_icon.svg'
    return []
""")
        # App-drawn and deferred-present keep stub drivers; CAD boundary wires
        # are applied by the real Rust patcher against stock anchors below.
        for name in (INPUTS[0], INPUTS[2]):
            write(self.root / name, """from pathlib import Path
def main():
    assert Path(SRC).parts[-2:] == ('source', 'blender')
""")
        self.source = self.root / "source fixture"
        (self.source / ".git").mkdir(parents=True)
        write(self.source / "CMakeLists.txt", "fixture\n")
        self.screen = self.source / "source/blender" / STATUSBAR_RELATIVE
        self.original_screen = "\n".join(STATUSBAR_ANCHORS)
        write(self.screen, self.original_screen)
        self.native_source = self.source / "source/blender"
        self.overlay_originals = {}
        for relative, old in OVERLAY_ANCHORS:
            self.overlay_originals[relative] = self.overlay_originals.get(relative, "") + old + "\n"
        # The painter patch anchors on stock text around the overlay's draw anchor.
        draw = "windowmanager/intern/wm_draw.cc"
        self.overlay_originals[draw] = self.overlay_originals[draw].replace(
            "  wm_draw_callbacks(win);\n  wmWindowViewport(win);\n",
            "  wmWindowViewport_ex(win, 0.0f);\n\n  wm_draw_callbacks(win);\n  wmWindowViewport(win);\n"
            "\n  /* Blend in floating regions (menus). */\n")
        # ...and on the composition's region blit, for region draw lists.
        self.overlay_originals[draw] += (
            "  /* Blit non-overlapping area regions. */\n  ED_screen_areas_iter (win, screen, area) {\n"
            "    for (ARegion &region : area->regionbase) {\n      if (!region.runtime->visible) {\n"
            "        continue;\n      }\n\n      if (region.overlap == false) {\n"
            "        /* Blit from off-screen buffer. */\n        wm_draw_region_blit(&region, view);\n"
            "      }\n    }\n  }\n")
        for relative, text in self.overlay_originals.items():
            write(self.native_source / relative, text)
        # Existing shell/packaging fixtures exercise the real Rust patch tool.
        self.preclose_originals = {}
        fixtures = {
            "windowmanager/intern/wm_window.cc": '#include "WM_api.hh"\nvoid wm_quit_with_optional_confirmation_prompt(bContext *C, wmWindow *win)\n{\n}\n',
            "makesrna/intern/rna_wm.cc": '#ifdef RNA_RUNTIME\nnamespace blender {\n\nstatic wmOperator *rna_OperatorProperties_find_operator\n  prop = RNA_def_property(srna, "operators", PROP_COLLECTION, PROP_NONE);\n',
        }
        for name, anchors in fixtures.items():
            path = self.native_source / name
            text = (path.read_text() if path.exists() else '') + anchors
            write(path, text)
            self.preclose_originals[name] = text
        host_fixtures = {
            "windowmanager/WM_api.hh": 'void WM_exit(bContext *C, int exit_code) ATTR_NORETURN;\n',
            "windowmanager/intern/wm_event_system.cc": '#include "WM_api.hh"\nvoid wm_event_do_handlers(bContext *C)\n{\n'
                "      CTX_wm_window_set(C, &win);\n\n#ifdef WITH_XR_OPENXR\n"
                "      if (event->type == EVT_XR_ACTION) {\n}\n",
            "windowmanager/intern/wm_init_exit.cc": '#include "WM_api.hh"\nvoid WM_exit_ex(bContext *C, const bool do_python_exit, const bool do_user_exit_actions)\n{\n}\nvoid WM_exit(bContext *C, const int exit_code)\n{\n}\n'
                "void WM_init(bContext *C, int argc, const char **argv)\n{\n"
                "  wm_homefile_read_ex(C, &read_homefile_params, nullptr, &params_file_read_post);\n}\n",
            "windowmanager/intern/wm_window.cc": 'void wm_window_free(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n  BKE_screen_area_map_free(&win->global_areas);\n}\nvoid wm_window_close(bContext *C, wmWindowManager *wm, wmWindow *win)\n{\n}\n',
            "windowmanager/intern/wm.cc": '#include "WM_api.hh"\nvoid wm_close_and_free(bContext *C, wmWindowManager *wm)\n{\n}\n',
            "windowmanager/intern/wm_files.cc": '#include "WM_api.hh"\nbool WM_file_read(bContext *C,\n                  const char *filepath,\n                  const bool use_scripts_autoexec_check,\n                  ReportList *reports)\n{\n}\nvoid wm_homefile_read_ex(bContext *C,\n                         const wmHomeFileRead_Params *params_homefile,\n                         ReportList *reports,\n                         wmFileReadPost_Params **r_params_file_read_post)\n{\n}\n',
            "windowmanager/CMakeLists.txt": '  intern/wm_draw.cc\n  intern/wm_event_system.cc\n  intern/wm_files.cc\n  intern/wm_init_exit.cc\nblender_add_lib_nolist(bf_windowmanager "${SRC}" "${INC}" "${INC_SYS}" "${LIB}")\n',
            # The scene-publication (blocker A5) and automation-service (A7) exports live
            # beside source/blender, in the stock version script.
            "../creator/symbols_unix.map": '{\nglobal:\n  /* Essential symbols for the program to start and exit. */\n  Py*;\nlocal:\n  *;\n};\n',
        }
        host_fixtures.update({
            "python/intern/CMakeLists.txt": '  bpy_interface.cc\n',
            "python/intern/bpy_interface.cc": '#include "../generic/bl_math_py_api.hh"\n    {"bl_math", BPyInit_bl_math},\n',
        })
        for name, anchors in host_fixtures.items():
            path = self.native_source / name
            text = (path.read_text() if path.exists() else '') + anchors
            write(path, text)
            self.preclose_originals[name] = text
        self.boundary_originals = {
            "makesdna/DNA_mesh_types.h": '  ME_FLAG_UNUSED_6 = 1 << 6,     /* cleared */\n',
            "makesrna/intern/rna_mesh.cc": '  RNA_define_verify_sdna(false);\n'
                '  prop = RNA_def_property(srna, "has_custom_normals", PROP_BOOLEAN, PROP_NONE);\n',
            "draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc":
                '  const BitSpan optimal_display_edges = mr.mesh->runtime->subsurf_optimal_display_edges;\n\n'
                '  Array<int8_t> edge_face_count(mr.edges_num, 0);\n'
                '          const float factor = edge_factor_calc(face_normals[other_face], face_normals[face]);\n'
                '          vbo_data[medata->corner_a] = factor;\n',
        }
        for name, anchors in self.boundary_originals.items():
            write(self.native_source / name, anchors)
        self.boundary_tool = self.root / 'boundary_wire_patcher'
        subprocess.run(['rustc', '--edition', '2024',
                        str(ROOT / 'blender_patches/boundary_wire_patcher.rs'),
                        '-o', str(self.boundary_tool)], check=True, capture_output=True, timeout=15)
        subprocess.run([str(self.boundary_tool), str(self.native_source)],
                       check=True, capture_output=True, timeout=5)
        self.host_tool = self.root / 'apply_host_core'
        subprocess.run(['rustc', '+1.95.0', '--edition', '2024',
                        str(ROOT / 'blender_patches/apply_host_core.rs'), '-o', str(self.host_tool)],
                       check=True, capture_output=True, timeout=15)
        subprocess.run([str(self.host_tool), str(self.native_source)],
                       check=True, capture_output=True, timeout=5)
        self.startup_tool = self.root / 'apply_native_startup'
        subprocess.run(['rustc', '+1.95.0', '--edition', '2024',
                        str(ROOT / 'blender_patches/apply_native_startup.rs'), '-o', str(self.startup_tool)],
                       check=True, capture_output=True, timeout=15)
        subprocess.run([str(self.startup_tool), str(self.native_source)],
                       check=True, capture_output=True, timeout=5)
        self.painter_tool = self.root / 'apply_native_painter'
        subprocess.run(['rustc', '+1.95.0', '--edition', '2024',
                        str(ROOT / 'blender_patches/apply_native_painter.rs'), '-o', str(self.painter_tool)],
                       check=True, capture_output=True, timeout=15)
        subprocess.run([str(self.painter_tool), str(self.native_source)],
                       check=True, capture_output=True, timeout=5)
        self.preclose_tool = self.root / 'apply_preclose'
        subprocess.run(['rustc', '--edition', '2024', str(ROOT / 'blender_patches/apply_preclose.rs'),
                        '-o', str(self.preclose_tool)], check=True, capture_output=True, timeout=15)
        subprocess.run([str(self.preclose_tool), str(self.native_source)], check=True, capture_output=True, timeout=5)
        self.statusbar_tool = self.root / 'apply_statusbar_height'
        subprocess.run(['rustc', '+1.95.0', '--edition', '2024',
                        str(ROOT / 'blender_patches/apply_statusbar_height.rs'),
                        '-o', str(self.statusbar_tool)], check=True, capture_output=True, timeout=15)
        self.overlay_tool = self.root / 'apply_window_overlay'
        subprocess.run(['rustc', '+1.95.0', '--edition', '2024',
                        str(ROOT / 'blender_patches/apply_window_overlay.rs'),
                        '-o', str(self.overlay_tool)], check=True, capture_output=True, timeout=15)
        self.overlay_header = self.native_source / OVERLAY_HEADER
        self.install = self.root / "installed fixture"
        self.binary = self.install / "blender"
        write(self.binary, BINARY, executable=True)
        self.marker = self.install / ".narwhal3d-native-runtime.json"
        self.commands = self.root / "commands"
        self.log = self.root / "build-commands.log"
        write(self.commands / "git", f"""#!/bin/sh
case "$*" in
  *'rev-parse HEAD') printf '%s\\n' "${{FIXTURE_COMMIT:-{COMMIT}}}" ;;
  *'status --porcelain --untracked-files=no') printf '%s' "${{FIXTURE_DIRTY:-}}" ;;
  *) exit 90 ;;
esac
""", executable=True)
        write(self.commands / "cmake", """#!/bin/sh
printf '%s\\n' "$*" >> "$FIXTURE_LOG"
grep -q 'narwhal_statusbar_fixed_height();' "$FIXTURE_SCREEN" || exit 91
grep -q 'BPY_callback_window_draw' "$FIXTURE_OVERLAY_HEADER" || exit 93
""", executable=True)
        # Only Cargo's build orchestration is stubbed; both patchers run for real.
        write(self.commands / "cargo", """#!/bin/sh
printf '%s\\n' "$*" >> "$FIXTURE_CARGO_LOG"
target=''
while [ "$#" -gt 0 ]; do
  if [ "$1" = '--target-dir' ]; then shift; target=$1; fi
  shift
done
[ -n "$target" ] || exit 94
mkdir -p "$target/x86_64-unknown-linux-gnu/release"
printf 'fixture archive\\n' > "$target/x86_64-unknown-linux-gnu/release/libnarwhal_host_core.a"
""", executable=True)
        write(self.commands / "ninja", "#!/bin/sh\nexit 92\n", executable=True)
        # The dynamic section of the fixture executable; a system codec here must be refused.
        write(self.commands / "readelf", """#!/bin/sh
[ "$1" = '-d' ] || exit 95
printf ' 0x0000000000000001 (NEEDED)             Shared library: [libc.so.6]\\n'
[ -z "${FIXTURE_NEEDED:-}" ] || printf ' 0x0000000000000001 (NEEDED)             Shared library: [%s]\\n' "$FIXTURE_NEEDED"
""", executable=True)
        self.codecs = {name: self.source / "lib/linux_x64" / relative for name, relative in CODECS.items()}
        for path in self.codecs.values():
            write(path, "fixture archive\n")
        self.env = dict(os.environ, PATH=str(self.commands) + os.pathsep + os.environ["PATH"],
                        PYTHONDONTWRITEBYTECODE="1", FIXTURE_LOG=str(self.log),
                        FIXTURE_SCREEN=str(self.screen),
                        FIXTURE_OVERLAY_HEADER=str(self.overlay_header),
                        FIXTURE_CARGO_LOG=str(self.root / 'cargo.log'))
        self.env.pop("BASH_ENV", None)
        self.env.pop("ENV", None)
        self.env.pop("FIXTURE_COMMIT", None)
        self.env.pop("FIXTURE_DIRTY", None)
        self.env.pop("FIXTURE_NEEDED", None)

    def run_builder(self, *args, ok=True):
        result = subprocess.run(["bash", "--noprofile", "--norc", str(self.script), *map(str, args)],
                                env=self.env, text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=15)
        if ok:
            self.assertEqual(result.returncode, 0, result.stdout)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
        return result.stdout

    def build(self, **kwargs):
        return self.run_builder("--source-dir", self.source, "--build-dir", self.root / "build",
                                "--install-dir", self.install, "--jobs", "1",
                                "--source-date-epoch", "1700000000", **kwargs)

    def record(self, **kwargs):
        return self.run_builder("--record-installed-provenance", "--source-dir", self.source,
                                "--install-dir", self.install,
                                "--source-date-epoch", "1700000000", **kwargs)

    def assert_marker(self):
        marker = json.loads(self.marker.read_text())
        self.assertEqual([item["path"] for item in marker["patch_inputs"]], list(CURRENT_INPUTS))
        records, aggregate = assemble.expected_patch_provenance(self.root)
        self.assertEqual(marker["patch_inputs"], records)
        self.assertEqual(marker["patch_aggregate_sha256"], aggregate)
        self.assertEqual(marker["binary_sha256"], hashlib.sha256(self.binary.read_bytes()).hexdigest())
        self.assertEqual(marker["blender_source_commit"], COMMIT)
        self.assertEqual(marker["build_source_date_epoch"], 1700000000)
        self.assertEqual(marker["build_timestamp_utc"], "2023-11-14T22:13:20Z")
        return marker

    def test_native_icon_bundle_is_required_before_build_admission(self):
        bundle = self.root / INPUTS[-1]
        bundle.unlink()
        output = self.run_builder("--self-check", ok=False)
        self.assertIn("required native patch input is missing", output)
        self.assertFalse(self.log.exists())
        self.assertFalse(self.marker.exists())

    def test_self_check_requires_regular_parseable_statusbar_and_overlay_patches(self):
        self.run_builder("--self-check")
        for name in ("blender_patches/apply_statusbar_height.rs", "blender_patches/apply_window_overlay.rs"):
            with self.subTest(patch=name):
                path = self.root / name
                original = path.read_text()
                path.unlink()
                self.assertIn("required native patch input", self.run_builder("--self-check", ok=False))
                path.symlink_to(ROOT / name)
                self.assertIn("symlinked", self.run_builder("--self-check", ok=False))
                path.unlink()
                write(path, original)
                self.run_builder("--self-check")

    def test_clean_build_applies_explicit_source_and_records_all_inputs(self):
        for name, text in self.preclose_originals.items():
            write(self.native_source / name, text)
        for name, text in self.boundary_originals.items():
            write(self.native_source / name, text)
        (self.native_source / 'windowmanager/WM_narwhal_close.hh').unlink()
        self.build()
        self.assertIn('ME_NARWHAL_BOUNDARY_WIRES = 1 << 6,',
                      (self.native_source / 'makesdna/DNA_mesh_types.h').read_text())
        self.assertIn('const float factor = boundary_wires_only ?\n                                   1.0f :',
                      (self.native_source /
                       'draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc').read_text())
        self.assertIn('NARWHAL_PRECLOSE_V1', (self.native_source / 'windowmanager/intern/wm_window.cc').read_text())
        subprocess.run([str(self.statusbar_tool), str(self.native_source), '--check'],
                       check=True, capture_output=True, timeout=5)
        subprocess.run([str(self.overlay_tool), str(self.native_source), '--check'],
                       check=True, capture_output=True, timeout=5)
        self.assertIn('narwhal_statusbar_fixed_height()', self.screen.read_text())
        self.assertIn('BPY_callback_window_draw', self.overlay_header.read_text())
        self.assert_marker()
        commands = self.log.read_text().splitlines()
        self.assertEqual(len(commands), 3)
        self.assertIn("--parallel 1", commands[1])
        archive = self.root / 'build/narwhal-host-core/x86_64-unknown-linux-gnu/release/libnarwhal_host_core.a'
        self.assertIn(f'-DNARWHAL_HOST_CORE_ARCHIVE={archive}', commands[0])
        # Both audio codecs stay on, and every static audio dependency is the pinned archive.
        self.assertIn(f'-DLIBDIR={self.source / "lib/linux_x64"} -DWITH_CODEC_FFMPEG=ON -DWITH_CODEC_SNDFILE=ON', commands[0])
        self.assertIn(f'-DLIBSNDFILE_LIBRARY={self.codecs["SNDFILE"]}', commands[0])
        for name, path in self.codecs.items():
            self.assertIn(f'-DFFMPEG_{name}_LIBRARY={path}', commands[0])
        self.assertTrue(archive.is_file())
        self.assertIn('--release --locked --offline --target x86_64-unknown-linux-gnu',
                      (self.root / 'cargo.log').read_text())
        self.assertIn('NarwhalHostCoreLifetimeGuard',
                      (self.native_source / 'windowmanager/intern/wm_files.cc').read_text())
        # The native startup hook is installed after host_core, in the same build.
        self.assertIn('WM_narwhal_native_startup(CTX_data_main(C));',
                      (self.native_source / 'windowmanager/intern/wm_init_exit.cc').read_text())
        self.assertEqual((self.native_source / 'windowmanager/intern/wm_narwhal_startup.cc').read_text(),
                         (ROOT / 'native/host_core/host/wm_narwhal_startup.cc').read_text())
        self.assertTrue(commands[2].startswith("--install "))

    def test_missing_pinned_audio_archive_refuses_before_configure(self):
        for name, path in self.codecs.items():
            with self.subTest(codec=name):
                data = path.read_bytes()
                path.unlink()
                self.assertIn(f"pinned audio archive missing or symlinked: {path}", self.build(ok=False))
                self.assertFalse(self.log.exists())
                self.assertFalse(self.marker.exists())
                path.write_bytes(data)

    def test_lib_dir_pins_blender_libraries_and_audio_to_one_tree(self):
        # A builder whose cache was configured with an external LIBDIR (the portable
        # container mounts the pinned libraries outside the checkout) must keep that
        # tree for every library, not mix it with SOURCE/lib/linux_x64.
        libs = self.root / "blender-libs"
        for name, path in self.codecs.items():
            target = libs / CODECS[name]
            target.parent.mkdir(parents=True, exist_ok=True)
            path.rename(target)
        self.assertIn("pinned audio archive missing or symlinked", self.build(ok=False))
        self.assertIn(f"pinned library tree is missing: {self.root / 'absent'}",
                      self.run_builder("--source-dir", self.source, "--build-dir", self.root / "build",
                                       "--install-dir", self.install, "--lib-dir", self.root / "absent",
                                       ok=False))
        self.assertFalse(self.log.exists())
        self.run_builder("--source-dir", self.source, "--build-dir", self.root / "build",
                         "--install-dir", self.install, "--jobs", "1", "--lib-dir", libs,
                         "--source-date-epoch", "1700000000")
        configure = self.log.read_text().splitlines()[0]
        self.assertIn(f"-DLIBDIR={libs} ", configure)
        self.assertIn(f"-DLIBSNDFILE_LIBRARY={libs / CODECS['SNDFILE']}", configure)
        for name in CODECS:
            self.assertIn(f"-DFFMPEG_{name}_LIBRARY={libs / CODECS[name]}", configure)
        self.assertNotIn("lib/linux_x64", configure)
        self.assert_marker()

    def test_system_codec_dependency_is_refused_after_link(self):
        for library in ("libFLAC.so.14", "libsndfile.so.1", "libogg.so.0", "libvorbisenc.so.2",
                        "libopus.so.0", "libavcodec.so.61"):
            with self.subTest(library=library):
                self.env["FIXTURE_NEEDED"] = library
                self.assertIn("links a system audio/video codec", self.build(ok=False))
                self.assertFalse(self.marker.exists())
                self.assertIn("links a system audio/video codec", self.record(ok=False))
                self.assertFalse(self.marker.exists())
        self.env["FIXTURE_NEEDED"] = "libpulse.so.0"
        self.build()
        self.assert_marker()

    def test_host_closure_is_required_before_build_admission(self):
        for name in HOST_INPUTS:
            with self.subTest(source=name):
                path = self.root / name
                data = path.read_bytes()
                path.unlink()
                self.assertIn('required native patch input', self.run_builder('--self-check', ok=False))
                path.write_bytes(data)
        self.assertFalse(self.log.exists())
        self.assertFalse(self.marker.exists())

    def test_record_refuses_changed_host_header_without_repair(self):
        self.build()
        before = self.marker.read_bytes()
        header = self.native_source / 'windowmanager/WM_narwhal_host_core.hh'
        original = header.read_text()
        write(header, original + '// changed\n')
        self.assertIn('host_core patch missing or changed', self.record(ok=False))
        self.assertEqual(header.read_text(), original + '// changed\n')
        self.assertEqual(self.marker.read_bytes(), before)

    def test_record_refuses_missing_native_startup_hook_without_repair(self):
        self.build()
        before = self.marker.read_bytes()
        init = self.native_source / 'windowmanager/intern/wm_init_exit.cc'
        installed = init.read_text()
        unhooked = installed.replace('  WM_narwhal_native_startup(CTX_data_main(C));\n', '', 1)
        self.assertNotEqual(unhooked, installed)
        write(init, unhooked)
        self.assertIn('native startup', self.record(ok=False))
        self.assertEqual(init.read_text(), unhooked)
        self.assertEqual(self.marker.read_bytes(), before)

    def test_preclose_source_is_required_before_build_admission(self):
        (self.root / 'blender_patches/apply_preclose.rs').unlink()
        self.assertIn('required native patch input', self.run_builder('--self-check', ok=False))
        self.assertFalse(self.marker.exists())
        self.assertFalse(self.log.exists())

    def test_record_requires_preclose_header_without_repairing_it(self):
        self.build()
        before = self.marker.read_bytes()
        header = self.native_source / 'windowmanager/WM_narwhal_close.hh'
        header.unlink()
        self.assertIn('missing preclose header', self.record(ok=False))
        self.assertFalse(header.exists())
        self.assertEqual(self.marker.read_bytes(), before)

    def test_record_refuses_unapplied_boundary_wires_without_repairing_it(self):
        self.build()
        before = self.marker.read_bytes()
        extractor = self.native_source / 'draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc'
        write(extractor, self.boundary_originals['draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc'])
        self.assertIn('boundary wires patch not applied', self.record(ok=False))
        self.assertEqual(extractor.read_text(),
                         self.boundary_originals['draw/intern/mesh_extractors/extract_mesh_vbo_edge_fac.cc'])
        self.assertEqual(self.marker.read_bytes(), before)

    def test_clean_build_still_refuses_dirty_source(self):
        self.env["FIXTURE_DIRTY"] = " M source/blender/editors/screen/screen_edit.cc\n"
        self.assertIn("tracked modifications", self.build(ok=False))
        self.assertFalse(self.log.exists())
        self.assertFalse(self.marker.exists())
        self.assertEqual(self.screen.read_text(), self.original_screen)

    def test_record_only_shares_writer_without_patch_or_build(self):
        self.build()
        first = self.marker.read_bytes()
        self.log.unlink()
        self.env["FIXTURE_DIRTY"] = " M source/blender/editors/screen/screen_edit.cc\n"
        before = {path: path.read_bytes() for path in
                  [self.screen, *(self.native_source / name for name in OVERLAY_INPUTS)]}
        self.record()
        self.assertEqual(self.marker.read_bytes(), first)
        write(self.binary, BINARY + "# incremental install\n", executable=True)
        self.record()
        self.assert_marker()
        self.assertNotEqual(self.marker.read_bytes(), first)
        self.assertEqual({path: path.read_bytes() for path in before}, before)
        self.assertFalse(self.log.exists())

    def test_record_refuses_unpatched_source_without_repairing_it(self):
        write(self.marker, "old marker\n")
        self.assertIn("requires the current statusbar patch", self.record(ok=False))
        self.assertEqual(self.screen.read_text(), self.original_screen)
        self.assertEqual(self.marker.read_text(), "old marker\n")
        self.assertFalse(self.log.exists())

    def test_record_refuses_unpatched_overlay_without_repairing_it(self):
        subprocess.run([str(self.statusbar_tool), str(self.native_source)], check=True, capture_output=True, timeout=5)
        subprocess.run([str(self.overlay_tool), str(self.native_source)], check=True, capture_output=True, timeout=5)
        for relative, original_text in self.overlay_originals.items():
            with self.subTest(source=relative):
                path = self.native_source / relative
                patched = path.read_text()
                write(path, original_text)
                write(self.marker, "old marker\n")
                self.assertIn("requires the current window-overlay patch", self.record(ok=False))
                self.assertEqual(path.read_text(), original_text)
                self.assertEqual(self.marker.read_text(), "old marker\n")
                write(path, patched)
        self.assertFalse(self.log.exists())

    def test_record_refuses_missing_or_modified_overlay_header_without_repair(self):
        subprocess.run([str(self.statusbar_tool), str(self.native_source)], check=True, capture_output=True, timeout=5)
        subprocess.run([str(self.overlay_tool), str(self.native_source)], check=True, capture_output=True, timeout=5)
        header_text = self.overlay_header.read_text()
        self.overlay_header.unlink()
        write(self.marker, "old marker\n")
        self.assertIn("requires the current window-overlay header", self.record(ok=False))
        self.assertFalse(self.overlay_header.exists())
        self.assertEqual(self.marker.read_text(), "old marker\n")
        write(self.overlay_header, header_text + "// modified\n")
        self.assertIn("requires the current window-overlay header", self.record(ok=False))
        self.assertEqual(self.overlay_header.read_text(), header_text + "// modified\n")
        self.assertEqual(self.marker.read_text(), "old marker\n")
        self.assertFalse(self.log.exists())

    def test_record_refuses_stale_binary_and_wrong_commit(self):
        subprocess.run([str(self.statusbar_tool), str(self.native_source)], check=True, capture_output=True, timeout=5)
        subprocess.run([str(self.overlay_tool), str(self.native_source)], check=True, capture_output=True, timeout=5)
        write(self.marker, "old marker\n")
        for token in ("NARWHAL3D_STATUSBAR_HEIGHT", "NARWHAL3D_DEFER_FIRST_PRESENT",
                      "RNA_WINDOW_DRAW_HANDLE", "NARWHAL_HOST_CORE_PILOT_V1",
                      "NARWHAL_NATIVE_STARTUP_V1", "NARWHAL_NATIVE_PAINTER_V1"):
            write(self.binary, BINARY.replace(token, "old-runtime"), executable=True)
            self.assertIn("lacks the native patch marker", self.record(ok=False))
            self.assertEqual(self.marker.read_text(), "old marker\n")
        write(self.binary, BINARY, executable=True)
        self.env["FIXTURE_COMMIT"] = "0" * 40
        self.assertIn("source commit mismatch", self.record(ok=False))
        self.assertEqual(self.marker.read_text(), "old marker\n")
        self.assertFalse(self.log.exists())

    def test_packaging_verifier_requires_exact_statusbar_and_overlay_inputs(self):
        self.build()
        marker = self.assert_marker()
        appdir = self.root / "AppDir"
        lock = appdir / verify.LOCK_RELATIVE
        lock.parent.mkdir(parents=True)
        shutil.copyfile(ROOT / "packaging/linux-x86_64.lock.json", lock)
        runtime = appdir / verify.APP_ROOT_RELATIVE / verify.RUNTIME_RELATIVE
        shutil.copytree(self.install, runtime)
        identity = {
            "lock_sha256": hashlib.sha256(lock.read_bytes()).hexdigest(),
            "runtime_required_glibc": "2.35",
            "runtime_build_source_date_epoch": marker["build_source_date_epoch"],
            "runtime_build_timestamp_utc": marker["build_timestamp_utc"],
            "runtime_patch_aggregate_sha256": marker["patch_aggregate_sha256"],
            "runtime_binary_sha256": marker["binary_sha256"],
        }
        with patch.object(verify, "scan_runtime_glibc", return_value=((2, 35), self.binary)):
            verify.verify_lock_and_markers(appdir, identity)
            # Even self-consistent receipts cannot omit a patch or native icon bundle.
            complete_inputs = marker["patch_inputs"]
            binary = runtime / 'blender'
            original_binary = binary.read_bytes()
            binary.write_bytes(original_binary.replace(b'NARWHAL_HOST_CORE_PILOT_V1', b'missing-host-pilot-marker'))
            marker['binary_sha256'] = hashlib.sha256(binary.read_bytes()).hexdigest()
            identity['runtime_binary_sha256'] = marker['binary_sha256']
            write(runtime / self.marker.name, json.dumps(marker))
            with self.assertRaisesRegex(verify.VerificationError, 'host-core pilot marker'):
                verify.verify_lock_and_markers(appdir, identity)
            binary.write_bytes(original_binary.replace(b'NARWHAL_NATIVE_STARTUP_V1', b'missing-startup-hook-marker'))
            marker['binary_sha256'] = hashlib.sha256(binary.read_bytes()).hexdigest()
            identity['runtime_binary_sha256'] = marker['binary_sha256']
            write(runtime / self.marker.name, json.dumps(marker))
            with self.assertRaisesRegex(verify.VerificationError, 'native startup hook marker'):
                verify.verify_lock_and_markers(appdir, identity)
            binary.write_bytes(original_binary.replace(b'NARWHAL_NATIVE_PAINTER_V1', b'missing-native-painter-mark'))
            marker['binary_sha256'] = hashlib.sha256(binary.read_bytes()).hexdigest()
            identity['runtime_binary_sha256'] = marker['binary_sha256']
            write(runtime / self.marker.name, json.dumps(marker))
            with self.assertRaisesRegex(verify.VerificationError, 'native painter marker'):
                verify.verify_lock_and_markers(appdir, identity)
            binary.write_bytes(original_binary)
            marker['binary_sha256'] = hashlib.sha256(original_binary).hexdigest()
            identity['runtime_binary_sha256'] = marker['binary_sha256']
            for omitted in (*INPUTS[4:6], INPUTS[-1], *HOST_INPUTS):
                with self.subTest(omitted=omitted):
                    marker["patch_inputs"] = [item for item in complete_inputs
                                              if item["path"] != omitted]
                    aggregate = hashlib.sha256()
                    for item in marker["patch_inputs"]:
                        aggregate.update(item["path"].encode() + b"\0" + item["sha256"].encode() + b"\n")
                    marker["patch_aggregate_sha256"] = aggregate.hexdigest()
                    identity["runtime_patch_aggregate_sha256"] = aggregate.hexdigest()
                    write(runtime / self.marker.name, json.dumps(marker))
                    with self.assertRaisesRegex(verify.VerificationError, "patch input list"):
                        verify.verify_lock_and_markers(appdir, identity)


if __name__ == "__main__":
    unittest.main()
