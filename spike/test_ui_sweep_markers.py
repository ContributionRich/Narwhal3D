"""Focused consumer and ABI tests for revisioned UI sweep markers (#828).

Exercises `narwhal3d/native_sweep_markers.py` and the real production AST of
`narwhal3d/ui.py` (`_sweep_direction_markers`, `_draw_sweep_orientation_guides`,
`_sweep_orientation_click`, `_clear_sweep_guide_cache`) against the compiled
`narwhal_ui_core` library without importing `bpy`.
"""
from __future__ import annotations

import ast
import importlib
import os
from pathlib import Path
import subprocess
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
PKG_NAME = "_ui_sweep_markers_pkg"


def _ensure_pkg() -> str:
    if PKG_NAME not in sys.modules:
        pkg = types.ModuleType(PKG_NAME)
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules[PKG_NAME] = pkg
    return PKG_NAME


def _load_native_adapter():
    pkg_name = _ensure_pkg()
    return importlib.import_module(f"{pkg_name}.native_sweep_markers")


class _StubVector:
    def __init__(self, xyz):
        self.x, self.y, self.z = float(xyz[0]), float(xyz[1]), float(xyz[2])


def _project_point(region, rv3d, vec):
    # Perspective/viewport-dependent projection: translates by view offset and scales by zoom.
    m = rv3d.perspective_matrix
    sx = m[0][0]
    ox = m[0][3]
    sy = m[1][1]
    oy = m[1][3]
    return _StubVector((vec.x * sx + ox + region.width * 0.0, vec.y * sy + oy, 0.0))


def _load_ui_sweep_consumer():
    """Compile the real production sweep-marker AST from narwhal3d/ui.py."""
    pkg_name = _ensure_pkg()
    ui_source = (ROOT / "narwhal3d" / "ui.py").read_text(encoding="utf-8")
    tree = ast.parse(ui_source)

    wanted = {
        "_sweep_guide_cache",
        "_clear_sweep_guide_cache",
        "_project_sweep_guides",
        "_sweep_guide_key",
        "_sweep_direction_markers",
        "_draw_sweep_orientation_guides",
        "_sweep_orientation_click",
        "_restore_line_width",
        "_logical_line_width",
    }
    nodes = []
    for node in tree.body:
        if isinstance(node, ast.FunctionDef) and node.name in wanted:
            nodes.append(node)
        elif isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name) and target.id in wanted:
                    nodes.append(node)
                    break
    found_names = set()
    for node in nodes:
        if isinstance(node, ast.FunctionDef):
            found_names.add(node.name)
        else:
            for target in node.targets:
                if isinstance(target, ast.Name):
                    found_names.add(target.id)
    assert found_names == wanted, f"missing/extra sweep AST items: {wanted ^ found_names}"

    drawn_rects = []
    drawn_texts = []
    drawn_batches = []
    redraws = {"cmdbar": 0, "viewports": 0}
    logs = []
    ui_scale_box = [1.0]

    class _FakeGpuState:
        def __init__(self):
            self._blend = "NONE"
            self._width = 1.0

        def blend_get(self):
            return self._blend

        def line_width_get(self):
            return self._width

        def blend_set(self, val):
            self._blend = val

        def line_width_set(self, val):
            self._width = val

    fake_gpu = types.SimpleNamespace(state=_FakeGpuState())

    class _FakeShader:
        def __init__(self):
            self.bound = 0
            self.colors = []

        def bind(self):
            self.bound += 1

        def uniform_float(self, name, value):
            self.colors.append((name, value))

    fake_shader = _FakeShader()

    class _FakeBatch:
        def __init__(self, kind, data):
            self.kind = kind
            self.data = data

        def draw(self, shader):
            drawn_batches.append((self.kind, tuple(self.data["pos"])))

    class _FakeAppState:
        def __init__(self):
            self.active_command = None
            self.ctx = types.SimpleNamespace(id="ctx")

        def log(self, msg):
            logs.append(msg)

    app_state = _FakeAppState()

    ns = {
        "__name__": f"{pkg_name}.ui",
        "__package__": pkg_name,
        "PREVIEW_COLOR": (0.1, 0.7, 0.9, 1.0),
        "app_state": app_state,
        "_paint_gpu": lambda: fake_gpu,
        # The guides draw through the recording gpu, which keeps logical widths (#161).
        "_RECORDER": types.SimpleNamespace(gpu=fake_gpu),
        "_paint_shader": lambda: fake_shader,
        "_paint_batch_for_shader": lambda: (lambda _sh, kind, data: _FakeBatch(kind, data)),
        "_draw_rect": lambda _sh, x0, y0, x1, y1, color: drawn_rects.append((x0, y0, x1, y1, color)),
        "_draw_text": lambda x, y, text, size=13, color=None: drawn_texts.append((x, y, text, size)),
        "_ui_scale": lambda: ui_scale_box[0],
        "_pane_key": lambda area: (area.x, area.y),
        "redraw_cmdbar": lambda: redraws.__setitem__("cmdbar", redraws["cmdbar"] + 1),
        "_tag_redraw_viewports": lambda: redraws.__setitem__("viewports", redraws["viewports"] + 1),
    }
    exec(compile(ast.Module(body=nodes, type_ignores=[]), "narwhal3d/ui.py:sweep-markers", "exec"), ns)

    harness = types.SimpleNamespace(
        ns=ns,
        app_state=app_state,
        drawn_rects=drawn_rects,
        drawn_texts=drawn_texts,
        drawn_batches=drawn_batches,
        redraws=redraws,
        logs=logs,
        ui_scale_box=ui_scale_box,
    )
    return harness


class _FakeCmd:
    def __init__(self, guides):
        self._aligning = True
        self._guides = tuple(guides)
        self.reversals = []
        self.invalidations = []
        self._direction_error = None

    def orientation_guides(self):
        return self._guides if self._aligning else ()

    def reverse_section(self, index, ctx):
        self.reversals.append((index, ctx))
        anchor, tip, label = self._guides[index]
        flipped_tip = (2.0 * anchor[0] - tip[0], 2.0 * anchor[1] - tip[1], 2.0 * anchor[2] - tip[2])
        new_label = label.removesuffix(" R") if label.endswith(" R") else f"{label} R"
        updated = list(self._guides)
        updated[index] = (anchor, flipped_tip, new_label)
        self._guides = tuple(updated)
        return f"Sweep1: section {index + 1} direction reversed"

    def invalidate_mouse_selection(self, reason):
        self._direction_error = reason
        self.invalidations.append(reason)


def _make_viewport(x=0, y=0, width=800, height=600, sx=1.0, sy=1.0, ox=0.0, oy=0.0):
    area = types.SimpleNamespace(x=x, y=y)
    region = types.SimpleNamespace(width=width, height=height)
    mat = (
        (sx, 0.0, 0.0, ox),
        (0.0, sy, 0.0, oy),
        (0.0, 0.0, 1.0, 0.0),
        (0.0, 0.0, 0.0, 1.0),
    )
    rv3d = types.SimpleNamespace(perspective_matrix=mat)
    space = types.SimpleNamespace(region_3d=rv3d)
    return area, space, region, rv3d


class NativeSweepMarkerAdapterTests(unittest.TestCase):
    def test_missing_library_fails_closed(self):
        env = dict(os.environ)
        env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core.dll")
        adapter_path = ROOT / "narwhal3d" / "native_sweep_markers.py"
        code = (
            "import importlib.util, sys, types\n"
            f"pkg = types.ModuleType('narwhal3d'); pkg.__path__ = [r'{ROOT / 'narwhal3d'}']\n"
            "sys.modules['narwhal3d'] = pkg\n"
            f"spec = importlib.util.spec_from_file_location('narwhal3d.native_sweep_markers', r'{adapter_path}')\n"
            "mod = importlib.util.module_from_spec(spec)\n"
            "spec.loader.exec_module(mod)\n"
            "try:\n"
            "    mod.SweepMarkerSession()\n"
            "except mod.SweepMarkerNativeError as exc:\n"
            "    print('FAIL_CLOSED_OK:', type(exc).__name__)\n"
            "    sys.exit(0)\n"
            "sys.exit(1)\n"
        )
        res = subprocess.run([sys.executable, "-c", code], env=env, capture_output=True, text=True, check=False)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertIn("FAIL_CLOSED_OK: SweepMarkerNativeError", res.stdout)

    def test_literal_controls_and_stale_context_errors(self):
        nsm = _load_native_adapter()
        session = nsm.SweepMarkerSession()
        try:
            snap = session.snapshot(
                [((100.0, 50.0), (110.0, 50.0), "断面 λ")],
                1.0, 11, 22, 33, 44,
            )
            self.assertGreater(snap.revision, 0)
            self.assertEqual(len(snap.markers), 1)
            m = snap.markers[0]
            self.assertEqual((m.dx, m.dy), (1.0, 0.0))
            self.assertEqual(m.rect, (94.0, 44.0, 106.0, 56.0))
            self.assertEqual((m.text_x, m.text_y), (109.0, 59.0))
            self.assertEqual(m.label, "断面 λ")
            self.assertEqual(snap.lines[0], (100.0, 50.0))
            self.assertEqual(snap.lines[1], (124.0, 50.0))
            self.assertEqual(snap.lines[3], (117.0, 54.0))
            self.assertEqual(snap.lines[5], (117.0, 46.0))

            # Closed circle boundary at radius 12.0 vs 12.01
            self.assertEqual(session.hit(snap.revision, 11, 22, 33, 44, 112.0, 50.0), (nsm.HIT_ONE, 0))
            self.assertEqual(session.hit(snap.revision, 11, 22, 33, 44, 112.01, 50.0), (nsm.HIT_NONE, 0))

            # Stale view_revision rejects
            with self.assertRaises(nsm.StaleSweepMarkerSnapshotError):
                session.hit(snap.revision, 11, 22, 33, 45, 100.0, 50.0)
        finally:
            session.close()


class UiSweepMarkerConsumerTests(unittest.TestCase):
    def setUp(self):
        bpy_extras_mod = types.ModuleType("bpy_extras")
        view3d_utils_mod = types.ModuleType("bpy_extras.view3d_utils")
        view3d_utils_mod.location_3d_to_region_2d = _project_point
        bpy_extras_mod.view3d_utils = view3d_utils_mod
        mathutils_mod = types.ModuleType("mathutils")
        mathutils_mod.Vector = _StubVector
        self._sys_patch = patch.dict(
            sys.modules,
            {
                "bpy_extras": bpy_extras_mod,
                "bpy_extras.view3d_utils": view3d_utils_mod,
                "mathutils": mathutils_mod,
            },
        )
        self._sys_patch.start()
        self.addCleanup(self._sys_patch.stop)
        self.h = _load_ui_sweep_consumer()
        self.addCleanup(lambda: self.h.ns["_clear_sweep_guide_cache"]())

    def test_click_without_prior_draw_refuses_and_requests_redraw(self):
        cmd = _FakeCmd([((100.0, 50.0, 0.0), (110.0, 50.0, 0.0), "1")])
        self.h.app_state.active_command = cmd
        area, space, region, _ = _make_viewport()

        handled = self.h.ns["_sweep_orientation_click"](area, space, region, 100.0, 50.0)
        self.assertTrue(handled)
        self.assertEqual(cmd.reversals, [])
        self.assertIsNone(cmd._direction_error)
        self.assertEqual(len(self.h.logs), 1)
        self.assertIn("not drawn", self.h.logs[0])
        self.assertEqual(self.h.redraws["cmdbar"], 1)
        self.assertEqual(self.h.redraws["viewports"], 1)

    def test_view_change_without_redraw_rejects_old_snapshot_then_redraw_targets_new_revision(self):
        cmd = _FakeCmd([
            ((100.0, 50.0, 0.0), (110.0, 50.0, 0.0), "1"),
            ((300.0, 150.0, 0.0), (310.0, 150.0, 0.0), "2"),
        ])
        self.h.app_state.active_command = cmd
        area, space, region, rv3d = _make_viewport()
        pane = (area.x, area.y)

        # Draw revision R1 at original view (marker 0 at (100, 50)).
        count = self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d)
        self.assertEqual(count, 2)
        rev1_entry = self.h.ns["_sweep_guide_cache"][pane]
        rev1_session = rev1_entry[1]
        self.assertEqual(rev1_entry[2].revision, 1)

        # Alter view (pan/zoom matrix) WITHOUT redrawing, then click at old marker 0 (100, 50)
        # and also at the unprojected new marker 0 position (180, 50). Neither may reverse!
        rv3d.perspective_matrix = (
            (1.0, 0.0, 0.0, 80.0),
            (0.0, 1.0, 0.0, 0.0),
            (0.0, 0.0, 1.0, 0.0),
            (0.0, 0.0, 0.0, 1.0),
        )
        self.h.ns["_sweep_orientation_click"](area, space, region, 100.0, 50.0)
        self.assertEqual(cmd.reversals, [])
        self.assertIsNone(cmd._direction_error)
        self.assertIn("stale", self.h.logs[-1])
        self.assertNotIn(pane, self.h.ns["_sweep_guide_cache"])
        self.assertEqual(rev1_session._handle, 0)
        self.assertEqual(self.h.redraws["viewports"], 1)

        # Even if a resize happens without redraw after a draw, it refuses without reversing.
        count = self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d)
        self.assertEqual(count, 2)
        region.width = 1024
        self.h.ns["_sweep_orientation_click"](area, space, region, 180.0, 50.0)
        self.assertEqual(cmd.reversals, [])
        self.assertIn("stale", self.h.logs[-1])

        # Redraw publishes the new revision at the resized/panned view, and click targets it.
        count = self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d)
        self.assertEqual(count, 2)
        self.h.ns["_sweep_orientation_click"](area, space, region, 180.0, 50.0)
        self.assertEqual(len(cmd.reversals), 1)
        self.assertEqual(cmd.reversals[0][0], 0)
        self.assertEqual(cmd._guides[0][2], "1 R")

    def test_guide_change_without_redraw_rejects_then_redraw_clicks_new_revision(self):
        cmd = _FakeCmd([
            ((100.0, 50.0, 0.0), (110.0, 50.0, 0.0), "1"),
            ((250.0, 50.0, 0.0), (260.0, 50.0, 0.0), "2"),
        ])
        self.h.app_state.active_command = cmd
        area, space, region, rv3d = _make_viewport()
        pane = (area.x, area.y)

        # Draw R1 and click marker 0 -> reverses section 0 (which updates cmd._guides to "1 R").
        self.assertEqual(self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d), 2)
        self.h.ns["_sweep_orientation_click"](area, space, region, 100.0, 50.0)
        self.assertEqual(len(cmd.reversals), 1)
        self.assertEqual(cmd._guides[0][2], "1 R")

        # Click again immediately WITHOUT redrawing (guides changed to R2): must refuse!
        old_session = self.h.ns["_sweep_guide_cache"][pane][1]
        self.h.ns["_sweep_orientation_click"](area, space, region, 250.0, 50.0)
        self.assertEqual(len(cmd.reversals), 1)
        self.assertIn("stale", self.h.logs[-1])
        self.assertNotIn(pane, self.h.ns["_sweep_guide_cache"])
        self.assertEqual(old_session._handle, 0)

        # Redraw draws the updated guides, then clicking marker 1 reverses section 1.
        self.assertEqual(self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d), 2)
        self.h.ns["_sweep_orientation_click"](area, space, region, 250.0, 50.0)
        self.assertEqual([idx for idx, _ in cmd.reversals], [0, 1])
        self.assertEqual(cmd._guides[1][2], "2 R")

    def test_empty_guides_and_pane_eviction_close_handles_consistently(self):
        cmd = _FakeCmd([((100.0, 50.0, 0.0), (110.0, 50.0, 0.0), "1")])
        self.h.app_state.active_command = cmd
        sessions = []
        for idx in range(10):
            area, _, region, rv3d = _make_viewport(x=idx * 100, y=0)
            self.assertEqual(self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d), 1)
            sessions.append(self.h.ns["_sweep_guide_cache"][(area.x, area.y)][1])

        # Cache size stays bounded; evicted sessions have closed handles.
        self.assertEqual(len(self.h.ns["_sweep_guide_cache"]), 1)
        for evicted in sessions[:-1]:
            self.assertEqual(evicted._handle, 0)
        self.assertNotEqual(sessions[-1]._handle, 0)

        # Empty guides in draw clears cache and closes remaining handle.
        cmd._guides = ()
        area, space, region, rv3d = _make_viewport(x=900, y=0)
        self.assertEqual(self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d), 0)
        self.assertEqual(self.h.ns["_sweep_guide_cache"], {})
        self.assertEqual(sessions[-1]._handle, 0)

        # Empty guides in click also clears cache/handles and refuses without reversal.
        cmd._guides = (((100.0, 50.0, 0.0), (110.0, 50.0, 0.0), "1"),)
        self.assertEqual(self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d), 1)
        active_session = self.h.ns["_sweep_guide_cache"][(area.x, area.y)][1]
        cmd._guides = ()
        self.assertTrue(self.h.ns["_sweep_orientation_click"](area, space, region, 100.0, 50.0))
        self.assertEqual(cmd.reversals, [])
        self.assertEqual(self.h.ns["_sweep_guide_cache"], {})
        self.assertEqual(active_session._handle, 0)
        self.assertIn("no guides", self.h.logs[-1])

    def test_overlap_and_modifier_refusals_do_not_reverse(self):
        cmd = _FakeCmd([
            ((100.0, 50.0, 0.0), (110.0, 50.0, 0.0), "1"),
            ((100.0, 50.0, 0.0), (100.0, 60.0, 0.0), "2"),
        ])
        self.h.app_state.active_command = cmd
        area, space, region, rv3d = _make_viewport()

        self.assertEqual(self.h.ns["_draw_sweep_orientation_guides"](area, region, rv3d), 2)
        self.h.ns["_sweep_orientation_click"](area, space, region, 100.0, 50.0)
        self.assertEqual(cmd.reversals, [])
        self.assertIn("overlap", self.h.logs[-1])

        self.h.ns["_sweep_orientation_click"](area, space, region, 100.0, 50.0, shift=True)
        self.assertEqual(cmd.reversals, [])
        self.assertEqual(len(cmd.invalidations), 1)
        self.assertIn("unmodified marker click", self.h.logs[-1])


if __name__ == "__main__":
    unittest.main(verbosity=2)
