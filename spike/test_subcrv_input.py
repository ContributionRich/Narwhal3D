"""Focused tests for the shared SubCrv input helper, Rust ABI, and command wiring.

Runs on both Windows (native DLL + AST wiring checks) and Linux CI (full
``rhino3dm`` exact curve, geometric shortest-arc, preview, and command smoke tests).
Detailed planner/edge-case tests live in ``native/pure_core/src/subcrv.rs``.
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
    elif sys.platform == "darwin":
        name = "libnarwhal_pure_core.dylib"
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


class NativeSubCrvWiringTests(unittest.TestCase):
    """Minimal DLL ABI and static command-wiring checks (Windows + Linux CI)."""

    @classmethod
    def setUpClass(cls):
        _ensure_native_env()
        with _isolated_narwhal_modules():
            cls.ns = importlib.import_module("narwhal3d.native_subcrv")
            cls.ns._reset_for_tests()

    def setUp(self):
        self.ns._reset_for_tests()

    def test_native_library_required_no_silent_fallback(self):
        self.assertTrue(self.ns.available())
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            self.ns._reset_for_tests()
            self.assertFalse(self.ns.available())
            with self.assertRaises(self.ns.NativeSubCrvError):
                self.ns.plan_interval(0.0, 10.0, 2.0, 6.0)
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "does_not_exist.bin")}):
            self.ns._reset_for_tests()
            with self.assertRaises(self.ns.NativeSubCrvError):
                self.ns.plan_interval(0.0, 10.0, 2.0, 6.0)

    def test_plan_interval_dll_round_trip_arc_lengths_and_refusals(self):
        # Open normalization
        wrapped, intervals = self.ns.plan_interval(2.0, 10.0, 7.5, 3.0)
        self.assertFalse(wrapped)
        self.assertEqual(intervals, [(3.0, 7.5)])
        self.assertGreaterEqual(self.ns._native_calls, 1)

        # Closed wrap via parameter fallback
        wrapped, intervals = self.ns.plan_interval(0.0, 8.0, 1.0, 7.0, closed=True)
        self.assertTrue(wrapped)
        self.assertEqual(intervals, [(7.0, 8.0), (0.0, 1.0)])

        # Closed geometric arc-length override (param span 2 < 8, but arc length 90 > 10)
        wrapped, intervals = self.ns.plan_interval(
            0.0, 10.0, 1.0, 3.0, closed=True, arc_lengths=(90.0, 10.0)
        )
        self.assertTrue(wrapped)
        self.assertEqual(intervals, [(3.0, 10.0), (0.0, 1.0)])

        # Coincident / out-of-domain refusals propagate as SubCrvInputError
        with self.assertRaises(self.ns.SubCrvInputError):
            self.ns.plan_interval(0.0, 8.0, 0.0, 8.0, closed=True)
        with self.assertRaises(self.ns.SubCrvInputError):
            self.ns.plan_interval(0.0, 8.0, -1.0, 4.0)

    def test_commands_subcrv_stage_prompts_and_opt_in_wiring(self):
        src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        tree = ast.parse(src)

        prompts_keys = None
        accepts = set()
        refusals = set()
        for node in tree.body:
            if isinstance(node, ast.Assign):
                for target in node.targets:
                    if isinstance(target, ast.Name) and target.id == "SUBCRV_STAGE_PROMPTS":
                        if isinstance(node.value, ast.Dict):
                            prompts_keys = {
                                k.value for k in node.value.keys
                                if isinstance(k, ast.Constant)
                            }
            elif isinstance(node, ast.ClassDef):
                for stmt in node.body:
                    if isinstance(stmt, ast.Assign):
                        for target in stmt.targets:
                            if isinstance(target, ast.Name) and target.id == "accepts_subcrv":
                                if isinstance(stmt.value, ast.Constant) and stmt.value.value is True:
                                    accepts.add(node.name)
                            if isinstance(target, ast.Name) and target.id == "subcrv_refusal":
                                refusals.add(node.name)

        self.assertEqual(prompts_keys, {"curve", "start", "end"})
        self.assertIn("DivideCmd", accepts)
        self.assertIn("OffsetCmd", accepts)
        self.assertTrue({"MoveCmd", "Rotate3DCmd", "ScaleCmd", "MirrorCmd"}.issubset(refusals))


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm unavailable")
class RealSdkSubCrvTests(unittest.TestCase):
    """Real openNURBS/rhino3dm smoke tests for SubCrv extraction and geometric arc length."""

    @classmethod
    def setUpClass(cls):
        _ensure_native_env()
        cls._iso_cm = _isolated_narwhal_modules()
        cls._iso_cm.__enter__()
        cls.ci = importlib.import_module("narwhal3d.curve_inputs")
        cls.arclength = importlib.import_module("narwhal3d.arclength")
        cls.commands = importlib.import_module("narwhal3d.commands")

    @classmethod
    def tearDownClass(cls):
        cls._iso_cm.__exit__(None, None, None)

    def test_exact_rational_nurbs_and_closed_circle_subcrv(self):
        arc = _real_r3.NurbsCurve.CreateFromArc(_real_r3.Arc(
            _real_r3.Point3d(2.0, 0.0, 0.0),
            _real_r3.Point3d(math.sqrt(2.0), math.sqrt(2.0), 0.0),
            _real_r3.Point3d(0.0, 2.0, 0.0),
        ))
        orig_domain = (arc.Domain.T0, arc.Domain.T1)
        sub = self.ci.extract_subcurve_from_points(
            arc, (2.0, 0.0, 0.0), (math.sqrt(2.0), math.sqrt(2.0), 0.0), source_name="Arc"
        )
        # Source curve untouched
        self.assertEqual((arc.Domain.T0, arc.Domain.T1), orig_domain)
        nc = sub.curve.ToNurbsCurve()
        self.assertEqual(nc.Degree, arc.Degree)
        self.assertTrue(nc.IsRational)
        self.assertLess(sub.curve.PointAtStart.DistanceTo(_real_r3.Point3d(2.0, 0.0, 0.0)), 1e-6)
        self.assertLess(
            sub.curve.PointAtEnd.DistanceTo(_real_r3.Point3d(math.sqrt(2.0), math.sqrt(2.0), 0.0)),
            1e-6,
        )

        # Closed circle wrapping across seam (t=0) + preview samples
        circle = _real_r3.Circle(2.0).ToNurbsCurve()
        wrapped = self.ci.extract_subcurve_from_points(
            circle,
            (2.0 * math.cos(0.25 * math.pi), 2.0 * math.sin(0.25 * math.pi), 0.0),
            (2.0 * math.cos(1.75 * math.pi), 2.0 * math.sin(1.75 * math.pi), 0.0),
            source_name="Circle",
        )
        self.assertTrue(wrapped.wrapped)
        self.assertEqual(len(wrapped.intervals), 2)
        self.assertTrue(wrapped.curve.IsValid)
        samples = self.ci.sample_subcurve_preview(
            circle, circle.Domain.T0 + 0.1, circle.Domain.T1 - 0.1
        )
        self.assertGreaterEqual(len(samples), 4)

    def test_closed_curve_selects_geometrically_shorter_arc(self):
        # Closed PolyCurve: semicircle of length 5*pi (~15.708) on [0, 1]
        # + straight line of length 10.0 on [1, 10].
        # Parameter span [0, 1] is much shorter than [1, 10], but the straight
        # segment [1, 10] is geometrically shorter (10.0 < 15.708).
        seg_arc = _real_r3.NurbsCurve.CreateFromArc(_real_r3.Arc(
            _real_r3.Point3d(0.0, 0.0, 0.0),
            _real_r3.Point3d(5.0, 5.0, 0.0),
            _real_r3.Point3d(10.0, 0.0, 0.0),
        ))
        seg_arc.Domain = _real_r3.Interval(0.0, 1.0)
        seg_line = _real_r3.LineCurve(
            _real_r3.Point3d(10.0, 0.0, 0.0),
            _real_r3.Point3d(0.0, 0.0, 0.0),
        )
        seg_line.Domain = _real_r3.Interval(1.0, 10.0)
        poly = _real_r3.PolyCurve()
        self.assertTrue(poly.Append(seg_arc))
        self.assertTrue(poly.Append(seg_line))
        self.assertTrue(poly.IsClosed)

        t_joint, _, _ = self.ci.project_point_to_curve(poly, (10.0, 0.0, 0.0))
        sub = self.ci.trim_subcurve(poly, poly.Domain.T0, t_joint, source_name="NonUniformClosed")
        self.assertTrue(sub.wrapped)
        self.assertAlmostEqual(self.arclength.length_of(sub.curve), 10.0, places=4)

    def test_command_subcrv_prompt_and_refusal_smoke(self):
        cmd = self.commands.DivideCmd()
        msg, done = cmd.on_action_option("SubCrv", types.SimpleNamespace(model=None))
        self.assertFalse(done)
        self.assertIsNone(msg)
        self.assertIsNotNone(cmd._subcrv_state)
        self.assertEqual(cmd._subcrv_state["stage"], "curve")
        self.assertIn(self.commands.SUBCRV_STAGE_PROMPTS["curve"], cmd.prompt)

        move = self.commands.MoveCmd()
        refusal, done = move.on_action_option("SubCrv", types.SimpleNamespace(model=None))
        self.assertFalse(done)
        self.assertIn("Move", refusal)


if __name__ == "__main__":
    unittest.main(verbosity=2)
