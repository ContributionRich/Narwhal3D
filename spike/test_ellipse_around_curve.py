"""Parity, FFI boundary, refusal, and Undo tests for ``Ellipse AroundCurve`` (#37).

Standalone tests verify ``narwhal3d.native_ellipse_around_curve`` and the C ABI
exports ``narwhal_pure_core_curve_perp_frame_v1`` and
``narwhal_pure_core_ellipse_around_curve_v1`` directly against the compiled
``narwhal_pure_core`` shared library (DLL/SO) with an independent math oracle.
Full command tests (``NarwhalModel``, ``EllipseCmd``, ``preview``, ``Undo``/``Redo``,
and explicit refusals) run when ``rhino3dm`` is available in the active Python
environment.
"""
from __future__ import annotations

import ctypes
import importlib.util
import math
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg

from narwhal3d import native_ellipse_around_curve as native_ac  # noqa: E402

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _load_pkg_module(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _norm(a):
    return math.sqrt(_dot(a, a))


def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _oracle_solve(center, tangent, axis1_pick, axis2_pick_or_dist):
    """Independent specification oracle for perpendicular-plane ellipse axes."""
    t_len = _norm(tangent)
    assert t_len > 1e-12
    n = tuple(c / t_len for c in tangent)
    d1 = _sub(axis1_pick, center)
    k1 = _dot(d1, n)
    d1_plane = tuple(d1[i] - k1 * n[i] for i in range(3))
    a = _norm(d1_plane)
    assert a >= 1e-9
    u = tuple(c / a for c in d1_plane)
    v = _cross(n, u)
    v_len = _norm(v)
    v = tuple(c / v_len for c in v)
    if isinstance(axis2_pick_or_dist, (int, float)):
        b_signed = float(axis2_pick_or_dist)
        b = b_signed
    else:
        d2 = _sub(axis2_pick_or_dist, center)
        b_signed = _dot(d2, v)
        b = abs(b_signed)
    assert b >= 1e-9
    a1 = tuple(center[i] + a * u[i] for i in range(3))
    a2 = tuple(center[i] + b_signed * v[i] for i in range(3))
    return center, a1, a2, n, a, b


class EllipseAroundCurveNativeTests(unittest.TestCase):
    def setUp(self):
        native_ac._reset_for_tests()

    def test_perp_frame_orthonormal_right_handed_and_deterministic(self):
        cases = [
            ((1.0, 0.0, 0.0), (0.0, 0.0, 1.0)),
            ((0.0, 0.0, 3.0), (0.0, 0.0, 1.0)),   # parallel to up_hint -> fallback
            ((0.0, -5.0, 0.0), (0.0, 1.0, 0.0)),  # anti-parallel to up_hint -> fallback
            ((2.0, -3.0, 6.0), (0.0, 0.0, 0.0)),  # zero hint -> fallback
            ((1.0, 2.0, 3.0), None),
        ]
        for tangent, hint in cases:
            with self.subTest(tangent=tangent, hint=hint):
                e1, e2, n = native_ac.curve_perp_frame(tangent, up_hint=hint)
                self.assertAlmostEqual(_norm(e1), 1.0, places=12)
                self.assertAlmostEqual(_norm(e2), 1.0, places=12)
                self.assertAlmostEqual(_norm(n), 1.0, places=12)
                self.assertAlmostEqual(_dot(e1, e2), 0.0, places=12)
                self.assertAlmostEqual(_dot(e1, n), 0.0, places=12)
                self.assertAlmostEqual(_dot(e2, n), 0.0, places=12)
                self.assertAlmostEqual(_dot(_cross(e1, e2), n), 1.0, places=12)

    def test_solve_matches_oracle_for_off_plane_picks_and_scalar_distance(self):
        cases = [
            ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 4.0, 0.0), (0.0, 0.0, 2.0)),
            ((2.0, 3.0, 4.0), (2.0, 2.0, 2.0), (10.0, 5.0, 9.0), (4.0, 3.0, 3.0)),
            ((1.0, -2.0, 5.0), (0.0, 0.0, -4.0), (4.0, -2.0, 9.0), 3.25),
            ((1.0, 2.0, 3.0), (3.0, -4.0, 12.0), (1.0, 7.0, 3.0), (-2.0, 2.0, -5.0)),
        ]
        for center, tangent, p1, p2 in cases:
            with self.subTest(center=center, tangent=tangent, p2=p2):
                before = native_ac._native_calls
                sol = native_ac.solve_ellipse_around_curve(center, tangent, p1, p2)
                self.assertEqual(native_ac._native_calls, before + 1)
                oc, oa1, oa2, on, oa, ob = _oracle_solve(center, tangent, p1, p2)
                for got, want in ((sol.center, oc), (sol.axis1, oa1), (sol.axis2, oa2), (sol.normal, on)):
                    for i in range(3):
                        self.assertAlmostEqual(got[i], want[i], places=12)
                self.assertAlmostEqual(sol.semi_a, oa, places=12)
                self.assertAlmostEqual(sol.semi_b, ob, places=12)
                u = _sub(sol.axis1, sol.center)
                v = _sub(sol.axis2, sol.center)
                self.assertAlmostEqual(_dot(u, sol.normal), 0.0, places=12)
                self.assertAlmostEqual(_dot(v, sol.normal), 0.0, places=12)
                self.assertAlmostEqual(_dot(u, v), 0.0, places=12)

    def test_refuses_degenerate_inputs_and_missing_library(self):
        with self.assertRaises(ValueError):
            native_ac.curve_perp_frame((0.0, 0.0, 0.0))
        with self.assertRaises(ValueError):
            native_ac.solve_ellipse_around_curve((0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (0.0, 0.0, 5.0), (0.0, 2.0, 0.0))
        with self.assertRaises(ValueError):
            native_ac.solve_ellipse_around_curve((0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (3.0, 0.0, 0.0), (6.0, 0.0, 4.0))
        with self.assertRaises(ValueError):
            native_ac.solve_ellipse_around_curve((0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (3.0, 0.0, 0.0), 0.0)
        with self.assertRaises(ValueError):
            native_ac.solve_ellipse_around_curve((0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (3.0, 0.0, 0.0), -2.0)
        with self.assertRaises(ValueError):
            native_ac.solve_ellipse_around_curve((float("nan"), 0.0, 0.0), (0.0, 0.0, 1.0), (3.0, 0.0, 0.0), 1.0)
        with self.assertRaises(ValueError):
            native_ac.solve_ellipse_around_curve((0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (3.0, 0.0, 0.0), True)

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_ac._reset_for_tests()
            with self.assertRaises(native_ac.NativeEllipseAroundCurveError):
                native_ac.curve_perp_frame((1.0, 0.0, 0.0))

        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "missing_pure_core.dll"
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(missing)}):
                native_ac._reset_for_tests()
                with self.assertRaises(native_ac.NativeEllipseAroundCurveError):
                    native_ac.solve_ellipse_around_curve(
                        (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 2.0, 0.0), (0.0, 0.0, 1.0)
                    )

    def test_c_abi_short_buffer_overlap_and_flags_leave_output_untouched(self):
        frame_fn, solve_fn = native_ac._bindings()
        inp = (ctypes.c_double * 16)(
            0.0, 0.0, 0.0,
            1.0, 0.0, 0.0,
            0.0, 0.0, 1.0,
            0.0, 3.0, 0.0,
            0.0, 0.0, 2.0,
            0.0,
        )
        out = (ctypes.c_double * 20)(*([native_ac._SENTINEL_F64] * 20))
        self.assertEqual(solve_fn(inp, 16, 0, out, 8), -3)
        self.assertTrue(all(out[i] == native_ac._SENTINEL_F64 for i in range(20)))
        self.assertEqual(solve_fn(inp, 16, 2, out, 20), -1)
        self.assertTrue(all(out[i] == native_ac._SENTINEL_F64 for i in range(20)))
        self.assertEqual(
            frame_fn(ctypes.cast(ctypes.byref(inp, 24), native_ac._DOUBLEP), 3, None, 0, out, 4),
            -3,
        )
        self.assertTrue(all(out[i] == native_ac._SENTINEL_F64 for i in range(20)))

        overlap = (ctypes.c_double * 28)(*([0.0] * 28))
        overlap[3] = 1.0
        overlap[8] = 1.0
        overlap[10] = 3.0
        overlap[14] = 2.0
        self.assertEqual(
            solve_fn(overlap, 16, 0, ctypes.cast(ctypes.byref(overlap, 32), native_ac._DOUBLEP), 20),
            -1,
        )


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm runtime required for full EllipseCmd host tests")
class EllipseAroundCurveCommandTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cplane = _load_pkg_module("cplane", "narwhal3d/cplane.py")
        cls.bridge = _load_pkg_module("bridge", "narwhal3d/bridge.py")
        cls.model_mod = _load_pkg_module("model", "narwhal3d/model.py")
        _load_pkg_module("options", "narwhal3d/options.py")
        cls.undo_mod = _load_pkg_module("undo", "narwhal3d/undo.py")
        cls.commands = _load_pkg_module("commands", "narwhal3d/commands.py")
        cls.preview = _load_pkg_module("preview", "narwhal3d/preview.py")

    def setUp(self):
        native_ac._reset_for_tests()

    def _make_ctx(self, plane=None):
        model_mod = self.model_mod
        undo_mod = self.undo_mod

        class HeadlessCtx:
            def __init__(self, cplane_val):
                self.model = model_mod.NarwhalModel()
                self.undo = undo_mod.UndoStack()
                self.plane = cplane_val
                self._selected = []
                self._n = 0

            def begin_undo(self, label):
                self.undo.begin(label)

            def end_undo(self):
                return self.undo.end()

            def note_change(self, label=None):
                if not self.undo.enabled:
                    return False
                if self.undo.recording and self.undo.captured:
                    return False
                implicit = not self.undo.recording
                if implicit:
                    self.undo.begin(label or "Change")
                captured = self.undo.capture(self.model.snapshot())
                if implicit:
                    self.undo.end()
                return captured

            def undo_last(self):
                record = self.undo.undo(self.model.snapshot())
                if record is None:
                    return None
                self.model.restore(record.before)
                return record.name

            def redo_last(self):
                record = self.undo.redo(self.model.snapshot())
                if record is None:
                    return None
                self.model.restore(record.after)
                return record.name

            def active_cplane(self):
                return self.plane

            def selected_objects(self):
                return list(self._selected)

            def select_by_names(self, names):
                self._selected = [types.SimpleNamespace(name=n) for n in names]
                return self._selected

            def geom_by_name(self, name):
                oid = self.model.object_id_by_name(name)
                if not oid:
                    return None
                obj = self.model.file.Objects.FindId(oid)
                return obj.Geometry if obj is not None else None

            def add_geometry(self, geom, base_name, layer_index=None):
                self.note_change(base_name)
                self._n += 1
                nm = f"{base_name}_{self._n}"
                self.model.add_object(geom, nm, 0 if layer_index is None else layer_index)
                return nm, nm

            def rebuild_display(self):
                pass

        return HeadlessCtx(plane)

    def _run(self, ctx, lines):
        cmd = type(self.commands.COMMANDS["ellipse"])()
        msg, done = cmd.begin(ctx)
        for line in lines:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return cmd, msg, done

    def _samples(self, curve, n=64):
        dom = curve.Domain
        return [(p.X, p.Y, p.Z) for p in
                (curve.PointAt(dom.T0 + (dom.T1 - dom.T0) * k / n) for k in range(n + 1))]

    def test_around_tilted_line_snaps_center_projects_axes_and_records_single_undo(self):
        ctx = self._make_ctx(self.cplane.WORLD_TOP)
        # Tilted 3D line along (1, 1, 1) from (0, 0, 0) to (6, 6, 6).
        rail = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(6, 6, 6))
        ctx.model.add_object(rail, "Rail", 0)

        # Pick center slightly off the line: (2, 1, 3) -> closest point on (t,t,t) is (2, 2, 2).
        # Pick axis1 off the perp plane: (2+2+3, 2+2-3, 2+2) = (7, 1, 4), projected -> (3, -3, 0), a=sqrt(18).
        # Pick axis2 as scalar distance 2.5.
        cmd, msg, done = self._run(
            ctx, ["AroundCurve", "Rail", "2,1,3", "7,1,4", "2.5"]
        )
        self.assertTrue(done, msg)
        self.assertIn("Created", msg)
        self.assertEqual(ctx.model.object_count(), 2)
        self.assertEqual(ctx.undo.undo_names(), ["Ellipse"])

        ell_id = ctx.model.object_id_by_name("Ellipse_1")
        ell = ctx.model.file.Objects.FindId(ell_id).Geometry
        self.assertIsInstance(ell, r3.NurbsCurve)
        self.assertEqual(ell.Degree, 2)
        self.assertTrue(ell.IsRational)
        self.assertTrue(ell.IsClosed)
        # rhino3dm 8.35's IsEllipse() is False for this app's exact rational ellipses
        # (measured: also for make_ellipse on WorldXY, where the curve satisfies the
        # ellipse equation to 8e-16). The exact check is the sampled equation below.

        tangent_unit = tuple(1.0 / math.sqrt(3.0) for _ in range(3))
        center = (2.0, 2.0, 2.0)
        pts = self._samples(ell)
        for p in pts:
            rel = _sub(p, center)
            self.assertLess(abs(_dot(rel, tangent_unit)), 1e-9)

        u_unit = (1.0 / math.sqrt(2.0), -1.0 / math.sqrt(2.0), 0.0)
        v_unit = _cross(tangent_unit, u_unit)
        a = math.sqrt(18.0)
        b = 2.5
        for p in pts:
            rel = _sub(p, center)
            cu = _dot(rel, u_unit) / a
            cv = _dot(rel, v_unit) / b
            self.assertAlmostEqual(cu * cu + cv * cv, 1.0, places=9)

        # Undo and Redo round-trip (single Undo step).
        undo_msg, _ = type(self.commands.COMMANDS["undo"])().begin(ctx)
        self.assertEqual(undo_msg, "Undoing Ellipse")
        self.assertEqual(ctx.model.object_count(), 1)
        redo_msg, _ = type(self.commands.COMMANDS["redo"])().begin(ctx)
        self.assertEqual(redo_msg, "Redoing Ellipse")
        self.assertEqual(ctx.model.object_count(), 2)

    def test_around_nurbs_curve_with_preselection_point_pick_and_preview(self):
        ctx = self._make_ctx(self.cplane.WORLD_TOP)
        nurbs = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(0, 0, 0), r3.Point3d(4, 3, 2), r3.Point3d(8, 0, 4)], 2
        )
        ctx.model.add_object(nurbs, "CurveA", 0)
        ctx.select_by_names(["CurveA"])

        cmd = type(self.commands.COMMANDS["ellipse"])()
        cmd.begin(ctx)
        msg, done = cmd.feed("AroundCurve", ctx)
        self.assertFalse(done)
        self.assertTrue(cmd.prompt.startswith("Select curve"), cmd.prompt)
        # Empty Enter confirms preselected curve.
        msg, done = cmd.feed("", ctx)
        self.assertFalse(done)
        # prompts carry their option list here, e.g. "Ellipse center ( ... ):"
        self.assertTrue(cmd.prompt.startswith("Ellipse center"), cmd.prompt)
        self.assertEqual(cmd.steps[cmd.step_index][0], "Ellipse center:")
        self.assertEqual(cmd.steps[0][0], "Select curve:", "still in the AroundCurve flow")
        cmd.feed("4,1.5,2", ctx)
        cmd.feed("4,5.5,2", ctx)

        # Check live preview and axis_constraint on step 3.
        segs = self.preview.segments(
            "ellipse", cmd.args, (4.0, 1.5, 4.0), self.cplane.WORLD_TOP,
            resolve=ctx.geom_by_name, cmd=cmd,
        )
        self.assertGreaterEqual(len(segs), 1)
        self.assertGreater(len(segs[0]), 16)
        constraint = cmd.axis_constraint(self.cplane.WORLD_TOP, resolve=ctx.geom_by_name)
        self.assertIsNotNone(constraint)

        msg, done = cmd.feed("4,1.5,4", ctx)
        self.assertTrue(done, msg)
        self.assertEqual(ctx.model.object_count(), 2)
        # The live preview at the final pick IS the committed ellipse: every preview
        # point lies on it (a generic CPlane ellipse preview would not).
        made = [o.Geometry for o in ctx.model.file.Objects if o.Attributes.Name != "CurveA"]
        self.assertEqual(len(made), 1)
        dom = made[0].Domain
        dense = [made[0].PointAt(dom.T0 + (dom.T1 - dom.T0) * i / 20000) for i in range(20001)]
        dense = [(p.X, p.Y, p.Z) for p in dense]
        for q in segs[0]:   # 20001 samples: spacing < 2e-3, so on-curve points are < 1e-3 away
            self.assertLess(min(math.dist(p, tuple(q)) for p in dense), 1e-3, q)

    def test_around_curve_explicit_refusals_leave_document_and_undo_clean(self):
        ctx = self._make_ctx(self.cplane.WORLD_TOP)
        ctx.model.add_object(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 5)), "ZLine", 0)
        ctx.model.add_object(r3.Circle(r3.Point3d(0, 0, 0), 5.0).ToNurbsCurve(), "Circle1", 0)
        ctx.model.add_object(r3.Point(r3.Point3d(1, 2, 3)), "Pt1", 0)
        # Degenerate zero-length curve.
        deg = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(1, 1, 1), r3.Point3d(1, 1, 1), r3.Point3d(1, 1, 1)], 2
        )
        ctx.model.add_object(deg, "DegCurve", 0)
        before_count = ctx.model.object_count()

        # Missing curve.
        _c, msg, done = self._run(ctx, ["AroundCurve", "NoSuchCurve", "0,0,0", "1,0,0", "2"])
        self.assertTrue(done)
        self.assertIn("no object named", msg)

        # Non-curve object.
        _c, msg, done = self._run(ctx, ["AroundCurve", "Pt1", "0,0,0", "1,0,0", "2"])
        self.assertTrue(done)
        self.assertIn("not a curve", msg)

        # Ambiguous center on circle axis.
        _c, msg, done = self._run(ctx, ["AroundCurve", "Circle1", "0,0,0", "5,0,0", "2"])
        self.assertTrue(done)
        self.assertIn("equidistant", msg)

        # Degenerate tangent.
        _c, msg, done = self._run(ctx, ["AroundCurve", "DegCurve", "1,1,1", "2,1,1", "2"])
        self.assertTrue(done)
        self.assertTrue("degenerate" in msg.lower() or "tangent" in msg.lower(), msg)

        # Axis1 collinear with curve tangent (along Z).
        _c, msg, done = self._run(ctx, ["AroundCurve", "ZLine", "0,0,2", "0,0,5", "2"])
        self.assertTrue(done)
        self.assertIn("first axis", msg)

        # Axis2 collinear with axis1.
        _c, msg, done = self._run(ctx, ["AroundCurve", "ZLine", "0,0,2", "3,0,2", "6,0,2"])
        self.assertTrue(done)
        self.assertIn("second axis", msg)

        # Zero scalar distance.
        _c, msg, done = self._run(ctx, ["AroundCurve", "ZLine", "0,0,2", "3,0,2", "0"])
        self.assertTrue(done)
        self.assertIn("second axis", msg)

        # AroundCurve chosen after picking first point.
        _c, msg, done = self._run(ctx, ["0,0,0", "AroundCurve"])
        self.assertFalse(done)
        self.assertIn("before the first point", msg)

        # Switching from AroundCurve to Corner before picking resets _flow cleanly.
        _c, msg, done = self._run(ctx, ["AroundCurve", "Corner", "0,0,0", "4,2,0"])
        self.assertTrue(done, msg)
        self.assertIn("Created", msg)
        self.assertEqual(ctx.model.object_count(), before_count + 1)
        type(self.commands.COMMANDS["undo"])().begin(ctx)

        self.assertEqual(ctx.model.object_count(), before_count)
        self.assertEqual(ctx.undo.undo_names(), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
