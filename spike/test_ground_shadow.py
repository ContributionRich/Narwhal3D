"""Parity, FFI boundary, and missing-library tests for Rust-backed ground shadow."""
from __future__ import annotations

import ast
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules.setdefault("narwhal3d", pkg)


def _load_ground_shadow():
    name = "narwhal3d.ground_shadow"
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, ROOT / "narwhal3d" / "ground_shadow.py")
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


ground_shadow = _load_ground_shadow()

if "NARWHAL_PURE_CORE" not in os.environ:
    lib_name = ground_shadow._library_name()
    candidate = ROOT / "native" / "pure_core" / "target" / "release" / lib_name
    if candidate.is_file():
        os.environ["NARWHAL_PURE_CORE"] = str(candidate)


def _signed_area(poly):
    n = len(poly)
    return 0.5 * sum(
        poly[i][0] * poly[(i + 1) % n][1] - poly[(i + 1) % n][0] * poly[i][1]
        for i in range(n)
    )


class GroundShadowNativeTests(unittest.TestCase):
    def setUp(self):
        ground_shadow._reset_for_tests()
        self.calls_before = ground_shadow._NATIVE_CALLS

    def test_convex_hull_square_interior_collinear_and_duplicates_ccw(self):
        pts = [
            (0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0),
            (0.5, 0.5), (0.25, 0.75), (0.5, 0.0), (1.0, 0.5),
            (0.5, 1.0), (0.0, 0.5), (-0.0, 0.0), (0.0, -0.0), (1.0, 1.0),
        ]
        hull = ground_shadow.convex_hull(pts)
        self.assertEqual(hull, [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)])
        self.assertGreater(_signed_area(hull), 0.0)
        self.assertGreater(ground_shadow._NATIVE_CALLS, self.calls_before)

    def test_convex_hull_degenerate_and_non_finite(self):
        self.assertEqual(ground_shadow.convex_hull([]), [])
        self.assertEqual(ground_shadow.convex_hull([(1.0, 2.0), (1.0, 2.0)]), [(1.0, 2.0)])
        self.assertEqual(
            ground_shadow.convex_hull([(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (3.0, 0.0)]),
            [(0.0, 0.0), (3.0, 0.0)],
        )
        for bad in (float("nan"), float("inf"), float("-inf")):
            with self.assertRaises(ValueError):
                ground_shadow.convex_hull([(bad, 0.0), (1.0, 0.0), (0.0, 1.0)])

    def test_ground_altitude_and_visibility(self):
        self.assertIsNone(ground_shadow.ground_altitude([]))
        self.assertEqual(
            ground_shadow.ground_altitude([([], 2.0, 5.0), ([], -1.5, 1.0)]),
            -1.5,
        )
        self.assertTrue(ground_shadow.visible_from(0.0, eye=(0.0, 0.0, 0.5)))
        self.assertFalse(ground_shadow.visible_from(0.0, eye=(0.0, 0.0, 0.0)))
        self.assertFalse(ground_shadow.visible_from(0.0, eye=(0.0, 0.0, -0.5)))
        self.assertTrue(ground_shadow.visible_from(0.0, view_dir_z=1.0))
        self.assertFalse(ground_shadow.visible_from(0.0, view_dir_z=0.0))
        self.assertFalse(ground_shadow.visible_from(0.0, view_dir_z=-1.0))
        self.assertFalse(ground_shadow.visible_from(0.0))

    def test_scene_shadow_alphas_corners_degenerate_and_non_finite(self):
        sq = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        self.assertEqual(ground_shadow.scene_shadow([]), ([], []))
        pos, alpha = ground_shadow.scene_shadow([(sq, 0.0, 1.0)])
        # 2 fan tris (6 verts) + 10 rings * 28 ring verts * 2 tris (1680 verts) = 1686 verts
        self.assertEqual(len(pos), 1686)
        self.assertEqual(len(alpha), 1686)
        self.assertAlmostEqual(max(alpha), 0.4, places=15)
        self.assertAlmostEqual(min(alpha), 0.0, places=15)
        self.assertTrue(all(abs(p[2] - (-1e-4)) < 1e-12 for p in pos))

        # Outer-ring corner turn steps around (0, 0) never exceed 15 degrees.
        spread = 0.25 * 1.0 + 0.65 * 1.0
        arc_step = math.radians(15.0)
        outer_start = 6 + 9 * 28 * 6
        corner_pts = [pos[outer_start + k * 6 + 1] for k in range(7)]
        for a, b in zip(corner_pts, corner_pts[1:]):
            va, vb = (a[0] / spread, a[1] / spread), (b[0] / spread, b[1] / spread)
            dot = max(-1.0, min(1.0, va[0] * vb[0] + va[1] * vb[1]))
            self.assertLessEqual(math.acos(dot), arc_step + 1e-12)

        for bad_hull in ([], [(0.0, 0.0)], [(0.0, 0.0), (1.0, 0.0)], [(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)]):
            self.assertEqual(ground_shadow.scene_shadow([(bad_hull, 0.0, 1.0)]), ([], []))

        for bad in (float("nan"), float("inf"), float("-inf")):
            self.assertEqual(
                ground_shadow.scene_shadow([(sq, 0.0, 1.0), ([(0.0, 0.0), (bad, 0.0), (1.0, 1.0)], 0.0, 1.0)]),
                ([], []),
            )
            self.assertEqual(ground_shadow.scene_shadow([(sq, bad, 1.0)]), ([], []))

    def test_missing_library_refusal_and_retired_twins(self):
        sq = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_narwhal_pure_core.dll")}):
            ground_shadow._reset_for_tests()
            with self.assertRaises(ground_shadow.NativeGroundShadowError):
                ground_shadow.convex_hull(sq)
            with self.assertRaises(ground_shadow.NativeGroundShadowError):
                ground_shadow.scene_shadow([(sq, 0.0, 1.0)])

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            ground_shadow._reset_for_tests()
            with self.assertRaises(ground_shadow.NativeGroundShadowError):
                ground_shadow.visible_from(0.0, eye=(0.0, 0.0, 1.0))

        gs_src = (ROOT / "narwhal3d" / "ground_shadow.py").read_text(encoding="utf-8")
        tree = ast.parse(gs_src)
        defined = {node.name for node in tree.body if isinstance(node, ast.FunctionDef)}
        for retired in ("_corner_angles", "_ring", "spread_of", "falloff", "shadow_triangles"):
            self.assertNotIn(retired, defined)

        ui_src = (ROOT / "narwhal3d" / "ui.py").read_text(encoding="utf-8")
        ui_tree = ast.parse(ui_src)
        draw_fn = next(
            node for node in ui_tree.body
            if isinstance(node, ast.FunctionDef) and node.name == "draw_ground_shadow"
        )
        try_nodes = [n for n in draw_fn.body if isinstance(n, ast.Try)]
        self.assertEqual(len(try_nodes), 1)
        try_names = {
            call.func.id for call in ast.walk(try_nodes[0])
            if isinstance(call, ast.Call) and isinstance(call.func, ast.Name)
        }
        self.assertIn("ground_shadow_objects", try_names)


if __name__ == "__main__":
    unittest.main(verbosity=2)
