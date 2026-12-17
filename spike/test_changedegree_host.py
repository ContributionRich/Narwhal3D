"""ChangeDegree on a real document: rational and trimmed masters, reload, Undo/Redo (#507).

Run: blender -b --python spike/test_changedegree_host.py
Python is required for the Blender document and history callbacks. The dense parameter check
of the native raise is in native/geometry_core/src/recipe.rs. There is no stand-in kernel:
without OCCT this suite fails.
"""
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

import bpy
import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
package = types.ModuleType("narwhal3d")
package.__path__ = [str(ROOT / "narwhal3d")]
sys.modules.setdefault("narwhal3d", package)
from narwhal3d import commands, kernel, model  # noqa: E402
from narwhal3d.kernel import occt_backend as backend  # noqa: E402

POLES = ((2, 0, 0), (2, 2, 1), (0, 2, 0), (-2, 2, -1), (-2, 0, .5))
WEIGHTS = (1, .7, 1.3, .6, 1)
KNOTS = (7, 7, 11, 14, 19, 19)
TRIM = (8.5, 16.25)


def rational():
    curve = r3.NurbsCurve(3, True, 3, len(POLES))
    for i, (p, w) in enumerate(zip(POLES, WEIGHTS)):
        curve.Points[i] = r3.Point4d(p[0] * w, p[1] * w, p[2] * w, w)
    for i, knot in enumerate(KNOTS):
        curve.Knots[i] = float(knot)
    return curve


def master_edge(first, last):
    """The same curve as an OCCT edge over [first, last]; a part of its range is a trim."""
    from OCP.BRep import BRep_Tool
    from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeEdge
    from OCP.TopAbs import TopAbs_EDGE
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS

    wire = backend.wire_from_curve({
        "ctype": "nurbs", "degree": 2, "poles": [list(map(float, p)) for p in POLES],
        "weights": list(map(float, WEIGHTS)), "knots": list(map(float, KNOTS))})
    edge = TopoDS.Edge(TopExp_Explorer(wire, TopAbs_EDGE).Current())
    curve = BRep_Tool.Curve_s(edge, 0.0, 1.0)
    return BRepBuilderAPI_MakeEdge(curve, first, last).Edge()


class ChangeDegreeHost(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not backend.available():
            raise RuntimeError(f"OCCT required: {backend.unavailable_reason()}")

    def context(self, trim=None):
        bpy.data.batch_remove(list(bpy.data.objects))
        first, last = trim or (KNOTS[0], KNOTS[-1])
        proxy = rational().Trim(first, last).ToNurbsCurve() if trim else rational()
        master = master_edge(float(first), float(last))
        kernel.register_master(proxy, master)
        kernel.record_recipe(proxy, backend.native_master_recipe(master))
        ctx = commands.NarwhalContext(model.NarwhalModel())
        ctx.model.add_object(proxy, "Curve", 0)
        ctx.rebuild_display()
        # As in the app: any table change captures the open record first.
        ctx.model.before_change = lambda: ctx.undo.recording and ctx.note_change()
        return ctx

    def change(self, ctx, degree):
        command = commands.ChangeDegreeCmd()
        message, done = command.begin(ctx)
        for line in ("Curve", "", str(degree)):
            self.assertFalse(done, message)
            message, done = command.feed(line, ctx)
        self.assertTrue(done, message)
        return message

    def assert_curve(self, geometry, degree, trim):
        """Proxy and master: the same degree, range and points as the untouched curve."""
        first, last = trim or (KNOTS[0], KNOTS[-1])
        master = kernel.master_of(geometry)
        self.assertIsNotNone(master)
        records = backend.edge_curves(master)
        self.assertEqual(len(records), 1)
        record = records[0]
        self.assertEqual((geometry.Degree, record["degree"]), (degree, degree))
        self.assertTrue(geometry.IsRational)
        self.assertGreater(max(record["weights"]) - min(record["weights"]), 1e-3)
        for got, want in ((geometry.Domain.T0, first), (geometry.Domain.T1, last),
                          (record["knots"][0], first), (record["knots"][-1], last)):
            self.assertAlmostEqual(got, want, places=12)
        rebuilt = r3.NurbsCurve(3, True, degree + 1, len(record["poles"]))
        for i, (p, w) in enumerate(zip(record["poles"], record["weights"])):
            rebuilt.Points[i] = r3.Point4d(p[0] * w, p[1] * w, p[2] * w, w)
        for i, knot in enumerate(record["knots"]):
            rebuilt.Knots[i] = float(knot)
        original = rational()
        for i in range(33):
            t = first + (last - first) * i / 32
            for curve in (geometry, rebuilt):
                self.assertLess(curve.PointAt(t).DistanceTo(original.PointAt(t)), 1e-12)

    def test_raise_reload_undo_and_redo(self):
        for trim in (None, TRIM):
            with self.subTest(trim=trim):
                ctx = self.context(trim)
                self.assert_curve(ctx.geom_by_name("Curve"), 2, trim)
                self.assertIn("degree raised 2 -> 5", self.change(ctx, 5))
                self.assert_curve(ctx.geom_by_name("Curve"), 5, trim)
                self.assertEqual(kernel.recipe_of(ctx.geom_by_name("Curve"))["kind"], "degree")
                with tempfile.TemporaryDirectory() as folder:
                    path = str(Path(folder) / "degree.3dm")
                    self.assertTrue(ctx.model.save(path))
                    reloaded = model.NarwhalModel.load(path)
                    saved = [o.Geometry for o in reloaded.file.Objects]
                    self.assertEqual(len(saved), 1)
                    self.assert_curve(saved[0], 5, trim)
                self.assertEqual(ctx.undo.undo_names(), ["ChangeDegree"])
                ctx.undo_last()
                self.assert_curve(ctx.geom_by_name("Curve"), 2, trim)
                self.assertEqual(ctx.undo.undo_names(), [])
                ctx.redo_last()
                self.assert_curve(ctx.geom_by_name("Curve"), 5, trim)
                self.assertEqual(ctx.undo.undo_names(), ["ChangeDegree"])

    def test_refusals_change_nothing_and_record_no_undo(self):
        ctx = self.context()
        self.assertIn("lowering", self.change(ctx, 1))
        with patch.object(backend, "increase_degree",
                          side_effect=kernel.KernelError("owned kernel fault")):
            self.assertIn("owned kernel fault", self.change(ctx, 5))
        self.assert_curve(ctx.geom_by_name("Curve"), 2, None)
        self.assertEqual(ctx.undo.undo_names(), [])


if __name__ == "__main__":
    result = unittest.main(argv=[__file__], exit=False, verbosity=2).result
    sys.exit(not result.wasSuccessful())
