"""Focused tests for Rust-backed Extend curve-end geometry and ExtendCmd wiring.

Runs on both Windows (native DLL adapter + refusal + missing-library + AST
retirement checks) and Linux CI (full ``rhino3dm`` exact line/polyline/arc/
polycurve/NURBS tests, single-undo ExtendCmd check, and .3dm save/reload of an
extended arc preserving its exact radius and degree-2 rational representation).
"""
from __future__ import annotations

import ast
from contextlib import contextmanager
import importlib
import math
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest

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


class NativeExtendDllTests(unittest.TestCase):
    """Direct DLL adapter tests (run on Windows and Linux without rhino3dm)."""

    def setUp(self):
        _ensure_native_env()
        self._saved_env = os.environ.get("NARWHAL_PURE_CORE")

    def tearDown(self):
        if self._saved_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = self._saved_env

    def test_missing_library_raises_named_error_with_no_fallback(self):
        with _isolated_narwhal_modules():
            ne = importlib.import_module("narwhal3d.native_extend")
            ne._reset_for_tests()
            os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "narwhal3d" / "native" / "does_not_exist.dll")
            self.assertFalse(ne.available())
            with self.assertRaises(ne.NativeExtendError):
                ne.parse_end("End")
            os.environ["NARWHAL_PURE_CORE"] = ""
            with self.assertRaises(ne.NativeExtendError):
                ne.natural_style(ne.SEG_ARC)

    def test_parse_natural_and_plan_exact_math(self):
        with _isolated_narwhal_modules():
            ne = importlib.import_module("narwhal3d.native_extend")
            ne._reset_for_tests()
            self.assertTrue(ne.available(), "native_extend library must be built and loadable")

            self.assertEqual(ne.parse_end("  start "), (ne.END_START, "Start"))
            self.assertEqual(ne.parse_end("END"), (ne.END_END, "End"))
            with self.assertRaises(ValueError):
                ne.parse_end("Middle")
            with self.assertRaises(ValueError):
                ne.parse_end("Start\x00junk")

            self.assertEqual(ne.parse_style("natural"), (ne.STYLE_NATURAL, "Natural"))
            self.assertEqual(ne.parse_style("Line"), (ne.STYLE_LINE, "Line"))
            self.assertEqual(ne.parse_style("Arc"), (ne.STYLE_ARC, "Arc"))
            self.assertEqual(ne.parse_style("Smooth"), (ne.STYLE_SMOOTH, "Smooth"))
            with self.assertRaises(ValueError):
                ne.parse_style("Cubic")

            self.assertEqual(ne.parse_join("merge"), (ne.JOIN_MODE_MERGE, "Merge"))
            self.assertEqual(ne.parse_join(" Yes "), (ne.JOIN_MODE_YES, "Yes"))
            self.assertEqual(ne.parse_join("NO"), (ne.JOIN_MODE_NO, "No"))
            with self.assertRaises(ValueError):
                ne.parse_join("Maybe")

            self.assertEqual(ne.natural_style(ne.SEG_POLYLINE), "Line")
            self.assertEqual(ne.natural_style(ne.SEG_ARC), "Arc")
            self.assertEqual(ne.natural_style(ne.SEG_OTHER), "Smooth")

            # 3-4-5 line extended by L=10 at End -> (1,2,3) to (10,14,3)
            line_plan = ne.plan(
                end_code=ne.END_END,
                end_name="End",
                style_code=ne.STYLE_NATURAL,
                style_raw="Natural",
                length=10.0,
                is_closed=False,
                end_seg_kind=ne.SEG_POLYLINE,
                whole_polyline=[(1.0, 2.0, 3.0), (4.0, 6.0, 3.0)],
            )
            self.assertEqual(line_plan["action"], ne.ACTION_MERGE_LINE)
            self.assertEqual(line_plan["join_order"], ne.JOIN_NONE)
            self.assertEqual(len(line_plan["points"]), 2)
            for got, exp in zip(line_plan["points"][1], (10.0, 14.0, 3.0)):
                self.assertAlmostEqual(got, exp, places=12)

            # 3-vertex polyline extended by L=5 at End
            poly_plan = ne.plan(
                end_code=ne.END_END,
                end_name="End",
                style_code=ne.STYLE_NATURAL,
                style_raw="Natural",
                length=5.0,
                is_closed=False,
                end_seg_kind=ne.SEG_POLYLINE,
                whole_polyline=[(0.0, 0.0, 0.0), (0.0, 5.0, 0.0), (3.0, 9.0, 0.0)],
            )
            self.assertEqual(poly_plan["action"], ne.ACTION_MERGE_POLYLINE)
            self.assertEqual(poly_plan["points"][0], (0.0, 0.0, 0.0))
            self.assertEqual(poly_plan["points"][1], (0.0, 5.0, 0.0))
            for got, exp in zip(poly_plan["points"][2], (6.0, 13.0, 0.0)):
                self.assertAlmostEqual(got, exp, places=12)

            # Non-unit radius arc (r=4.0, span=pi/2) extended by L=2.0 -> delta = 2.0/4.0 = 0.5 rad
            arc_plan = ne.plan(
                end_code=ne.END_END,
                end_name="End",
                style_code=ne.STYLE_NATURAL,
                style_raw="Natural",
                length=2.0,
                is_closed=False,
                end_seg_kind=ne.SEG_ARC,
                whole_arc=(4.0, 0.25, 0.25 + math.pi / 2.0),
                end_arc=(4.0, 0.25, 0.25 + math.pi / 2.0),
            )
            self.assertEqual(arc_plan["action"], ne.ACTION_MERGE_ARC)
            self.assertEqual(arc_plan["join_order"], ne.JOIN_NONE)
            self.assertEqual(arc_plan["keep_end"], ne.END_START)
            self.assertAlmostEqual(arc_plan["arc_domain"][0], 0.25, places=12)
            self.assertAlmostEqual(arc_plan["arc_domain"][1], 0.25 + math.pi / 2.0 + 0.5, places=12)

            # Free-form curve with Type=Line at Start -> JOIN_LINE oriented far -> p
            tan_plan = ne.plan(
                end_code=ne.END_START,
                end_name="Start",
                style_code=ne.STYLE_LINE,
                style_raw="Line",
                length=5.0,
                is_closed=False,
                end_seg_kind=ne.SEG_OTHER,
                end_point=(1.0, 2.0, 3.0),
                end_tangent=(0.0, 6.0, 8.0),
            )
            self.assertEqual(tan_plan["action"], ne.ACTION_JOIN_LINE)
            self.assertEqual(tan_plan["join_order"], ne.JOIN_EXT_THEN_CURVE)
            for got, exp in zip(tan_plan["points"][0], (1.0, -1.0, -1.0)):
                self.assertAlmostEqual(got, exp, places=12)
            self.assertEqual(tan_plan["points"][1], (1.0, 2.0, 3.0))

            # Refusals
            with self.assertRaisesRegex(ValueError, "Smooth is not implemented"):
                ne.plan(
                    end_code=ne.END_END,
                    end_name="End",
                    style_code=ne.STYLE_SMOOTH,
                    style_raw="Smooth",
                    length=1.0,
                    is_closed=False,
                    end_seg_kind=ne.SEG_POLYLINE,
                    whole_polyline=[(0.0, 0.0, 0.0), (5.0, 0.0, 0.0)],
                )
            with self.assertRaisesRegex(ValueError, "Smooth is not implemented"):
                ne.plan(
                    end_code=ne.END_END,
                    end_name="End",
                    style_code=ne.STYLE_NATURAL,
                    style_raw="Natural",
                    length=1.0,
                    is_closed=False,
                    end_seg_kind=ne.SEG_OTHER,
                    end_point=(0.0, 0.0, 0.0),
                    end_tangent=(1.0, 0.0, 0.0),
                )
            with self.assertRaisesRegex(ValueError, "BE an arc"):
                ne.plan(
                    end_code=ne.END_END,
                    end_name="End",
                    style_code=ne.STYLE_ARC,
                    style_raw="Arc",
                    length=1.0,
                    is_closed=False,
                    end_seg_kind=ne.SEG_POLYLINE,
                    whole_polyline=[(0.0, 0.0, 0.0), (5.0, 0.0, 0.0)],
                )
            with self.assertRaisesRegex(ValueError, "closed curve"):
                ne.plan(
                    end_code=ne.END_END,
                    end_name="End",
                    style_code=ne.STYLE_LINE,
                    style_raw="Line",
                    length=1.0,
                    is_closed=True,
                    end_seg_kind=ne.SEG_POLYLINE,
                )
            with self.assertRaisesRegex(ValueError, "positive length"):
                ne.plan(
                    end_code=ne.END_END,
                    end_name="End",
                    style_code=ne.STYLE_LINE,
                    style_raw="Line",
                    length=0.0,
                    is_closed=False,
                    end_seg_kind=ne.SEG_POLYLINE,
                )
            with self.assertRaisesRegex(ValueError, "full turn"):
                ne.plan(
                    end_code=ne.END_END,
                    end_name="End",
                    style_code=ne.STYLE_ARC,
                    style_raw="Arc",
                    length=2.0 * math.pi,
                    is_closed=False,
                    end_seg_kind=ne.SEG_ARC,
                    whole_arc=(2.0, 0.0, math.pi),
                )

            # Orientation helper
            self.assertFalse(ne.check_orient((1, 0, 0), (1, 0, 0), (0, 1, 0), 1e-6, "arc", "start"))
            self.assertTrue(ne.check_orient((1, 0, 0), (0, 1, 0), (1, 0, 0), 1e-6, "arc", "start"))
            with self.assertRaisesRegex(ValueError, "could not orient"):
                ne.check_orient((1, 0, 0), (0, 1, 0), (0, 0, 1), 1e-6, "arc", "start")

    def test_retirement_and_no_private_command_reachins(self):
        extend_src = (ROOT / "narwhal3d" / "extend.py").read_text(encoding="utf-8")
        tree = ast.parse(extend_src)
        defined = {node.name for node in ast.walk(tree) if isinstance(node, ast.FunctionDef)}
        retired = {
            "_extend_by_line",
            "_extend_polyline",
            "_line_extension",
            "_extend_by_arc",
            "_arc_geometry",
            "_check_span",
            "_widen_arc",
            "_continuation_arc",
            "_orient",
            "_normalise_end",
            "_normalise_style",
            "_normalise_join",
            "_end_point_and_outward_tangent",
            "_sub",
            "_dist",
            "_unit",
        }
        self.assertEqual(defined & retired, set(), f"retired Python twins still defined: {defined & retired}")

        commands_src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        for forbidden in ("extend._end_segment", "extend._normalise_end", "extend._try"):
            self.assertNotIn(forbidden, commands_src)


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm is required for full SDK curve and ExtendCmd tests")
class ExtendSdkAndCommandTests(unittest.TestCase):
    """Exact rhino3dm curve extension, Undo, and .3dm save/reload tests."""

    def setUp(self):
        _ensure_native_env()

    def test_line_polyline_arc_polycurve_and_refusals(self):
        import rhino3dm as r3
        from narwhal3d import bridge, extend

        # 1. Line merged into one longer LineCurve
        line = bridge.make_line((1, 2, 3), (4, 6, 3))
        out = extend.extend_curve(line, "End", 10.0, style="Natural", tolerance=1e-4)
        self.assertIsInstance(out, r3.LineCurve)
        self.assertAlmostEqual(out.PointAtStart.X, 1.0, places=9)
        self.assertAlmostEqual(out.PointAtEnd.X, 10.0, places=9)
        self.assertAlmostEqual(out.PointAtEnd.Y, 14.0, places=9)
        self.assertAlmostEqual(out.PointAtEnd.Z, 3.0, places=9)

        # 2. Polyline merged into one PolylineCurve; interior vertex unchanged
        pl = r3.PolylineCurve([r3.Point3d(0, 0, 0), r3.Point3d(0, 5, 0), r3.Point3d(3, 9, 0)])
        out_pl = extend.extend_curve(pl, "End", 5.0, style="Natural", tolerance=1e-4)
        self.assertIsInstance(out_pl, r3.PolylineCurve)
        self.assertEqual(out_pl.PointCount, 3)
        self.assertAlmostEqual(out_pl.Point(1).Y, 5.0, places=9)
        self.assertAlmostEqual(out_pl.Point(2).X, 6.0, places=9)
        self.assertAlmostEqual(out_pl.Point(2).Y, 13.0, places=9)

        # 3. Arc of radius r=5.0 extended by L=2.5 widens sweep by L/r = 0.5 rad (merged single rational degree-2 arc)
        arc = bridge.make_arc((5, 0, 0), (0, 5, 0), (-5, 0, 0))
        arc_before = arc.TryGetArc()
        span_before = abs(arc_before.AngleDomain.T1 - arc_before.AngleDomain.T0)
        out_arc = extend.extend_curve(arc, "End", 2.5, style="Natural", tolerance=1e-4)
        self.assertIsInstance(out_arc, r3.NurbsCurve)
        self.assertEqual(out_arc.Degree, 2)
        self.assertTrue(out_arc.IsRational)
        arc_after = out_arc.TryGetArc()
        self.assertIsNotNone(arc_after)
        self.assertAlmostEqual(arc_after.Radius, 5.0, places=9)
        span_after = abs(arc_after.AngleDomain.T1 - arc_after.AngleDomain.T0)
        self.assertAlmostEqual(span_after - span_before, 2.5 / 5.0, places=9)

        # 4. Free-form NURBS: Natural -> Smooth refusal; Line -> joined PolyCurve
        nurbs = r3.NurbsCurve.Create(
            False,
            3,
            [r3.Point3d(0, 0, 0), r3.Point3d(2, 3, 0), r3.Point3d(5, -1, 0), r3.Point3d(8, 2, 0)],
        )
        self.assertEqual(extend.natural_style_for(nurbs, "End"), "Smooth")
        with self.assertRaisesRegex(ValueError, "Smooth is not implemented"):
            extend.extend_curve(nurbs, "End", 2.0, style="Natural", tolerance=1e-4)
        joined = extend.extend_curve(nurbs, "End", 2.0, style="Line", tolerance=1e-4)
        self.assertIsInstance(joined, r3.PolyCurve)
        self.assertEqual(joined.SegmentCount, 2)
        self.assertFalse(joined.HasGap)

        # 5. Arc full-turn refusal & closed curve refusal
        with self.assertRaisesRegex(ValueError, "full turn"):
            extend.extend_curve(arc, "End", 5.0 * math.pi, style="Arc", tolerance=1e-4)
        circle = r3.Circle(4.0).ToNurbsCurve()
        with self.assertRaisesRegex(ValueError, "closed curve"):
            extend.extend_curve(circle, "End", 1.0, style="Natural", tolerance=1e-4)

        # 6. Public end_arc / end_segment adapter
        self.assertIsNotNone(extend.end_arc(arc, "End"))
        self.assertIsNone(extend.end_arc(line, "End"))

    def test_extend_cmd_single_undo_and_arc_save_reload_preserves_radius(self):
        import rhino3dm as r3
        from narwhal3d import bridge, commands, model

        m = model.NarwhalModel()
        ctx = commands.NarwhalContext(m)
        # Stub only the bpy-touching display hooks so this runs headless in PURE_SUITES.
        ctx.selected_objects = lambda: []
        ctx.rebuild_display = lambda: None
        ctx.select_by_names = lambda names, already_expanded=False: []
        ctx.object_by_name = lambda name: None

        def _headless_add_geometry(geom, base_name, layer_index=None, **_kw):
            ctx.note_change(base_name)
            display_name = ctx.next_name(base_name)
            oid = ctx.model.add_object(geom, display_name, layer_index)
            return oid, display_name

        ctx.add_geometry = _headless_add_geometry

        arc = bridge.make_arc((4, 0, 0), (0, 4, 0), (-4, 0, 0))
        oid, name = ctx.add_geometry(arc, "Arc")
        self.assertIsNotNone(oid)

        before_undo = len(ctx.undo.undo_names())
        cmd = type(commands.COMMANDS["extend"])()
        ctx.begin_undo(cmd.name)
        try:
            cmd.feed("2", ctx)
            cmd.pick_points = {1: (-3.9, 0.2, 0.0)}
            cmd.feed(name, ctx)
            msg, done = cmd.feed("", ctx)
        finally:
            ctx.end_undo()
        self.assertTrue(done, msg)
        self.assertEqual(len(ctx.undo.undo_names()), before_undo + 1)

        # Save and reload the extended arc, verifying exact radius preservation
        with tempfile.TemporaryDirectory(prefix="extend-arc-") as folder:
            path = str(Path(folder) / "extended_arc.3dm")
            self.assertTrue(m.save(path))
            reopened = model.NarwhalModel.load(path)
            objs = list(reopened.file.Objects)
            self.assertEqual(len(objs), 1)
            reloaded = objs[0].Geometry
            self.assertIsInstance(reloaded, r3.NurbsCurve)
            self.assertEqual(reloaded.Degree, 2)
            self.assertTrue(reloaded.IsRational)
            reloaded_arc = reloaded.TryGetArc()
            self.assertIsNotNone(reloaded_arc)
            self.assertAlmostEqual(reloaded_arc.Radius, 4.0, places=9)
            self.assertAlmostEqual(
                abs(reloaded_arc.AngleDomain.T1 - reloaded_arc.AngleDomain.T0),
                math.pi + 2.0 / 4.0,
                places=9,
            )

        # Undo restores the single original arc
        ctx.undo_last()
        restored = ctx.geom_by_name(name)
        self.assertIsNotNone(restored)
        restored_arc = restored.TryGetArc()
        self.assertIsNotNone(restored_arc)
        self.assertAlmostEqual(
            abs(restored_arc.AngleDomain.T1 - restored_arc.AngleDomain.T0),
            math.pi,
            places=9,
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
