"""Focused tests for Split/Trim cut-parameter policy in Rust (`curvex_cut_policy.rs`).

Runs on both Windows (native DLL ABI + AST retirement checks) and Linux CI
(full ``rhino3dm`` Split/Trim end-to-end checks). Detailed unit/FFI soundness
tests live in ``native/pure_core/src/curvex_cut_policy.rs``.
"""
from __future__ import annotations

import ast
from contextlib import contextmanager
import importlib
import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

try:
    import rhino3dm as _real_r3
    _HAVE_RHINO3DM = True
except ImportError:
    _real_r3 = None
    _HAVE_RHINO3DM = False


def _default_native_lib():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return Path(os.environ["NARWHAL_PURE_CORE"])
    if sys.platform == "win32":
        name = "narwhal_pure_core.dll"
    else:
        name = "libnarwhal_pure_core.so"
    for candidate in (
        ROOT / "narwhal3d" / "native" / name,
        ROOT / "native" / "pure_core" / "target" / "release" / name,
        ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / name,
    ):
        if candidate.is_file():
            return candidate
    return None


def _ensure_native_env():
    if "NARWHAL_PURE_CORE" not in os.environ:
        found = _default_native_lib()
        if found is not None:
            os.environ["NARWHAL_PURE_CORE"] = str(found)


@contextmanager
def _isolated_narwhal_modules():
    """Import narwhal3d submodules without leaking sys.modules or package state."""
    saved_modules = dict(sys.modules)
    existing_pkg = sys.modules.get("narwhal3d")
    saved_pkg_dict = dict(existing_pkg.__dict__) if existing_pkg is not None else None
    try:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules["narwhal3d"] = pkg
        yield pkg
    finally:
        for key in list(sys.modules):
            if key not in saved_modules:
                sys.modules.pop(key, None)
        for key, value in saved_modules.items():
            sys.modules[key] = value
        if existing_pkg is not None and saved_pkg_dict is not None:
            existing_pkg.__dict__.clear()
            existing_pkg.__dict__.update(saved_pkg_dict)


class NativeCutPolicyTests(unittest.TestCase):
    """DLL ABI, policy behavior, missing-library error, and AST retirement checks."""

    @classmethod
    def setUpClass(cls):
        _ensure_native_env()
        with _isolated_narwhal_modules():
            cls.ncp = importlib.import_module("narwhal3d.native_cut_policy")
            cls.ncp._reset_for_tests()

    def setUp(self):
        self.ncp._reset_for_tests()

    def test_missing_library_is_named_error_no_fallback(self):
        self.assertTrue(self.ncp.available())
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            self.ncp._reset_for_tests()
            self.assertFalse(self.ncp.available())
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.plan_splits(0.0, 10.0, False, True, [2.0, 6.0])
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_pure_core.bin")}):
            self.ncp._reset_for_tests()
            self.assertFalse(self.ncp.available())
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.snap_to_cutter_ends(0.0, 8.0, 1e-6, [6.000000108], [(6.0, 0.0)])
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.overlap_cut_params(0.0, math.tau, 1e-6, 0.21, 0.99, 120, [], [(0.2, 0.0), (1.0, 0.0)])
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.trim_select([2.0, 0.1, 3.0])
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.overlap_run(0.0, 1.0, 1e-6, 3, [0, 1, 2], [0.0] * 3)

    def test_report_146_corner_snap_to_exact_6(self):
        # Report #146: grazing solver hit at 6.000000108 on [0, 8] snaps to exact 6.0
        snapped = self.ncp.snap_to_cutter_ends(
            0.0, 8.0, 1e-6, [2.5, 6.000000108, 7.25], [(6.0, 0.0), (5.0, 0.0)]
        )
        self.assertEqual(snapped, [2.5, 6.0, 7.25])

    def test_partial_overlap_departures(self):
        cuts = self.ncp.overlap_cut_params(
            0.0,
            math.tau,
            1e-6,
            0.21,
            0.99,
            120,
            [0.6, 3.5],
            [(0.2, 1e-15), (1.0, 1e-15)],
        )
        self.assertEqual(cuts, [3.5, 0.2, 1.0])

    def test_dedupe_end_filtering_and_closed_curve_opening(self):
        # Collapse within (t1 - t0) * 1e-7, ignore curve ends within 1e-9, open closed curve.
        cuts, rejoin = self.ncp.plan_splits(
            0.0, 10.0, True, True, [0.0 + 5e-10, 3.0 + 4e-7, 3.0, 10.0 - 5e-10]
        )
        self.assertEqual(cuts, [3.0])
        self.assertFalse(rejoin)  # 0.0 + 5e-10 is within seam_eps = 1e-6

        cuts2, rejoin2 = self.ncp.plan_splits(
            0.0, 10.0, True, True, [3.0 + 4e-7, 3.0, 7.0]
        )
        self.assertEqual(cuts2, [3.0, 7.0])
        self.assertTrue(rejoin2)

        # Open non-dedupe (split_curve_at) keeps 4.0 + 8.85e-8 while ignoring 0.0
        raw_cuts, raw_rejoin = self.ncp.plan_splits(
            0.0, 8.0, False, False, [0.0, 4.0 + 8.85e-8, 5.5, 8.0]
        )
        self.assertEqual(raw_cuts, [4.0 + 8.85e-8, 5.5])
        self.assertFalse(raw_rejoin)

    def test_trim_select_and_invalid_refusals(self):
        drop_idx, kept = self.ncp.trim_select([4.0, 0.05, 1.5, 0.05])
        self.assertEqual(drop_idx, 1)
        self.assertEqual(kept, [0, 2, 3])

        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.plan_splits(5.0, 5.0, False, True, [5.0])
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.plan_splits(0.0, 10.0, False, True, [float("nan")])
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.trim_select([])
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.trim_select([-1.0, 0.5])

    def test_python_twins_retired_in_intersect(self):
        source = (ROOT / "narwhal3d" / "intersect.py").read_text(encoding="utf-8")
        tree = ast.parse(source)
        top_defs = {
            node.name
            for node in tree.body
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
        }
        for retired in ("_overlap_cut_params", "_snap_to_cutter_ends", "_departure", "_dedupe_params",
                        "_beyond_box", "_distances"):
            self.assertNotIn(retired, top_defs)
        for kept in ("split_curve_at", "split_curve_by", "split_curve_at_params", "trim_curve_by"):
            self.assertIn(kept, top_defs)
        self.assertIn("_native_cut_policy", source)


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm not available on this host")
class Rhino3dmCutPolicyIntegrationTests(unittest.TestCase):
    """End-to-end Split/Trim checks with rhino3dm when bundled SDK is present."""

    @classmethod
    def setUpClass(cls):
        _ensure_native_env()
        with _isolated_narwhal_modules():
            cls.ncp = importlib.import_module("narwhal3d.native_cut_policy")
            cls.ix = importlib.import_module("narwhal3d.intersect")

    def test_split_and_trim_circle_and_line(self):
        r3 = _real_r3
        line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
        c1 = r3.LineCurve(r3.Point3d(3, -1, 0), r3.Point3d(3, 1, 0))
        c2 = r3.LineCurve(r3.Point3d(7, -1, 0), r3.Point3d(7, 1, 0))
        pieces = self.ix.split_curve_by(line, [c1, c2])
        self.assertEqual(len(pieces), 3)
        kept = self.ix.trim_curve_by(line, [c1, c2], (5.0, 0.0, 0.0), pieces=pieces)
        self.assertEqual(len(kept), 2)
        self.assertAlmostEqual(kept[0].PointAtEnd.X, 3.0, places=9)
        self.assertAlmostEqual(kept[1].PointAtStart.X, 7.0, places=9)


if __name__ == "__main__":
    unittest.main(verbosity=2)
