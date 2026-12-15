"""Host integration tests for native ``Ellipse`` command family (#323).

Verifies ``narwhal3d.commands.EllipseCmd`` backed by ``native/command_core``
(``NC_COMMAND_ELLIPSE`` / ``NC_EFFECT_CREATE_ELLIPSE``) through the real
``narwhal_application_core`` shared library, ``bridge.make_ellipse`` /
``bridge.make_point``, ``preview.segments``, ``UndoStack``, and ``.3dm``
save/reload with real ``rhino3dm``.
"""
from __future__ import annotations

import importlib.util
import math
from pathlib import Path
import sys
import tempfile
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg

import rhino3dm as r3  # noqa: E402


def _load(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("cplane", "narwhal3d/cplane.py")
bridge = _load("bridge", "narwhal3d/bridge.py")
_load("options", "narwhal3d/options.py")
undo_mod = _load("undo", "narwhal3d/undo.py")
commands = _load("commands", "narwhal3d/commands.py")
preview = _load("preview", "narwhal3d/preview.py")


class _FileModel:
    """Real ``rhino3dm.File3dm`` document with copy-on-write byte snapshots and revision."""

    def __init__(self):
        self.file = r3.File3dm()
        self._rev = 0

    def object_registry_revision(self):
        return {"revision": self._rev, "owner": 1}

    def add_object(self, geom, name, layer_index=0):
        attrs = r3.ObjectAttributes()
        attrs.Name = name
        attrs.LayerIndex = layer_index
        self.file.Objects.Add(geom, attrs)
        self._rev += 1

    def object_count(self):
        return len(self.file.Objects)

    def snapshot(self):
        return self.file.Encode()

    def restore(self, snap):
        self.file = r3.File3dm.Decode(snap)
        self._rev += 1


class _HostCtx:
    def __init__(self, plane=None):
        self.model = _FileModel()
        self.undo = undo_mod.UndoStack()
        self.plane = plane or cplane.WORLD_TOP
        self._selected = []
        self._n = 0

    def begin_undo(self, label):
        self.undo.begin(label)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, label=None):
        if not self.undo.enabled or (self.undo.recording and self.undo.captured):
            return False
        implicit = not self.undo.recording
        if implicit:
            self.undo.begin(label or "Change")
        captured = self.undo.capture(self.model.snapshot())
        if implicit:
            self.undo.end()
        return captured

    def undo_last(self):
        rec = self.undo.undo(self.model.snapshot())
        if rec is None:
            return None
        self.model.restore(rec.before)
        return rec.name

    def redo_last(self):
        rec = self.undo.redo(self.model.snapshot())
        if rec is None:
            return None
        self.model.restore(rec.after)
        return rec.name

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return list(self._selected)

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if (obj.Attributes.Name or "").lower() == (name or "").lower():
                return obj.Geometry
        return None

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        self._n += 1
        nm = f"{base_name}_{self._n}"
        self.model.add_object(geom, nm, 0 if layer_index is None else layer_index)
        return nm, nm


def _run(ctx, lines):
    cmd = type(commands.COMMANDS["ellipse"])()
    msg, done = cmd.begin(ctx)
    for line in lines:
        if done:
            break
        msg, done = cmd.feed(line, ctx)
    return cmd, msg, done


def _samples(curve, n=64):
    dom = curve.Domain
    return [(p.X, p.Y, p.Z) for p in
            (curve.PointAt(dom.T0 + (dom.T1 - dom.T0) * k / n) for k in range(n + 1))]


def _check_ellipse_points(tc, curve, center, u_unit, v_unit, a, b, normal):
    tc.assertIsInstance(curve, r3.NurbsCurve)
    tc.assertEqual(curve.Degree, 2)
    tc.assertTrue(curve.IsRational)
    tc.assertTrue(curve.IsClosed)
    for p in _samples(curve):
        rel = tuple(p[i] - center[i] for i in range(3))
        tc.assertLess(abs(cplane.dot(rel, normal)), 1e-9)
        cu = cplane.dot(rel, u_unit) / a
        cv = cplane.dot(rel, v_unit) / b
        tc.assertAlmostEqual(cu * cu + cv * cv, 1.0, places=9)


class EllipseNativeHostTests(unittest.TestCase):
    def test_default_non_world_cplane_undo_redo_and_3dm_reload(self):
        tilted = cplane.CPlane((1.0, -2.0, 0.5), (0.6, 0.8, 0.0), (0.0, 0.0, 1.0))
        ctx = _HostCtx(tilted)
        cmd = type(commands.COMMANDS["ellipse"])()
        cmd.begin(ctx)
        self.assertTrue(cmd.prompt.startswith("Ellipse center "))
        cmd.feed("1,1,0", ctx)
        cmd.feed("4,1,0", ctx)
        # Live preview runs against native collected points without mutating document
        segs = preview.segments("ellipse", cmd.args, tilted.to_world(2.0, 5.0, 0.0), tilted, cmd=cmd)
        self.assertEqual(len(segs), 2)
        self.assertEqual(ctx.model.object_count(), 0)
        msg, done = cmd.feed("2,5,0", ctx)
        self.assertTrue(done, msg)
        self.assertEqual(msg, "Created Ellipse_1 (a=3, b=4)")
        self.assertEqual(ctx.model.object_count(), 1)
        self.assertEqual(ctx.undo.undo_names(), ["Ellipse"])

        center = tilted.to_world(1.0, 1.0, 0.0)
        ell = ctx.geom_by_name("Ellipse_1")
        _check_ellipse_points(self, ell, center, tilted.xaxis, tilted.yaxis, 3.0, 4.0, tilted.zaxis)

        # Save to .3dm and reload: rational and closed preserved exactly
        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / "ellipse.3dm")
            self.assertTrue(ctx.model.file.Write(path, 7))
            reloaded = r3.File3dm.Read(path)
            self.assertEqual(len(reloaded.Objects), 1)
            _check_ellipse_points(
                self, reloaded.Objects[0].Geometry, center, tilted.xaxis, tilted.yaxis,
                3.0, 4.0, tilted.zaxis,
            )

        # Single Undo / Redo
        self.assertEqual(ctx.undo_last(), "Ellipse")
        self.assertEqual(ctx.model.object_count(), 0)
        self.assertEqual(ctx.redo_last(), "Ellipse")
        self.assertEqual(ctx.model.object_count(), 1)

    def test_preview_cancel_leaves_document_and_undo_unchanged(self):
        ctx = _HostCtx(cplane.WORLD_TOP)
        cmd = type(commands.COMMANDS["ellipse"])()
        cmd.begin(ctx)
        cmd.feed("0,0,0", ctx)
        cmd.feed("4,0,0", ctx)
        segs = preview.segments("ellipse", cmd.args, (0.0, 2.0, 0.0), cplane.WORLD_TOP, cmd=cmd)
        self.assertEqual(len(segs), 2)
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done)
        self.assertEqual(msg, "Ellipse cancelled")
        self.assertEqual(ctx.model.object_count(), 0)
        self.assertEqual(ctx.undo.undo_names(), [])

    def test_corner_diameter_vertical_and_from_foci_mark_foci(self):
        tilted = cplane.CPlane((1.0, -2.0, 0.5), (0.6, 0.8, 0.0), (0.0, 0.0, 1.0))
        ctx = _HostCtx(tilted)
        cmd = type(commands.COMMANDS["ellipse"])()
        cmd.begin(ctx)
        cmd.feed("Corner", ctx)
        cmd.feed("0,0,0", ctx)
        self.assertFalse(cmd.permits_ortho())
        msg, done = cmd.feed("6,4,0", ctx)
        self.assertTrue(done)
        self.assertEqual(msg, "Created Ellipse_1 (a=3, b=2)")
        _check_ellipse_points(
            self, ctx.geom_by_name("Ellipse_1"), tilted.to_world(3.0, 2.0, 0.0),
            tilted.xaxis, tilted.yaxis, 3.0, 2.0, tilted.zaxis,
        )

        # Diameter
        ctx2 = _HostCtx(cplane.WORLD_TOP)
        _c, msg, done = _run(ctx2, ["Diameter", "-4,0,0", "4,0,0", "0,2,0"])
        self.assertTrue(done)
        self.assertEqual(msg, "Created Ellipse_1 (a=4, b=2)")

        # Vertical
        ctx3 = _HostCtx(cplane.WORLD_TOP)
        _c, msg, done = _run(ctx3, ["Vertical", "0,0,0", "3,0,0", "0,0,2"])
        self.assertTrue(done)
        self.assertEqual(msg, "Created Ellipse_1 (a=3, b=2)")
        _check_ellipse_points(
            self, ctx3.geom_by_name("Ellipse_1"), (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0), (0.0, 0.0, 1.0), 3.0, 2.0, (0.0, -1.0, 0.0),
        )

        # FromFoci + MarkFoci creates 2 points + 1 ellipse in ONE Undo record
        ctx4 = _HostCtx(cplane.WORLD_TOP)
        _c, msg, done = _run(ctx4, ["FromFoci", "MarkFoci", "-1.5,0,0", "1.5,0,0", "0,2,0"])
        self.assertTrue(done)
        self.assertEqual(msg, "Created Ellipse_3 (a=2.5, b=2)")
        self.assertEqual(ctx4.model.object_count(), 3)
        self.assertEqual(ctx4.undo.undo_names(), ["Ellipse"])
        self.assertEqual(ctx4.undo_last(), "Ellipse")
        self.assertEqual(ctx4.model.object_count(), 0)
        self.assertEqual(ctx4.redo_last(), "Ellipse")
        self.assertEqual(ctx4.model.object_count(), 3)

    def test_around_curve_compatibility_handoff_and_switch_back_to_native(self):
        ctx = _HostCtx(cplane.WORLD_TOP)
        ctx.model.add_object(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(6, 6, 6)), "Rail", 0)
        _c, msg, done = _run(ctx, ["AroundCurve", "Rail", "2,1,3", "7,1,4", "2.5"])
        self.assertTrue(done, msg)
        self.assertIn("Created", msg)
        self.assertEqual(ctx.model.object_count(), 2)

        # Switching from AroundCurve back to Corner before picking runs Corner natively
        ctx2 = _HostCtx(cplane.WORLD_TOP)
        _c, msg, done = _run(ctx2, ["AroundCurve", "Corner", "0,0,0", "4,2,0"])
        self.assertTrue(done, msg)
        self.assertEqual(msg, "Created Ellipse_1 (a=2, b=1)")
        self.assertEqual(ctx2.model.object_count(), 1)

    def test_retired_python_second_axis_end_is_absent(self):
        self.assertFalse(hasattr(commands.EllipseCmd, "second_axis_end"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
