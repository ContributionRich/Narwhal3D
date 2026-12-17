"""ChangeDegree on a real document: rational and trimmed masters, reload, Undo/Redo (#507).

Run: blender -b --python spike/test_changedegree_host.py
Python is required for the Blender document and history callbacks. The dense parameter check
of the native raise is in native/geometry_core/src/recipe.rs. There is no stand-in kernel:
without OCCT this suite fails.
"""
from pathlib import Path
import sys
import subprocess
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
from narwhal3d import commands, kernel, model, bridge, narwhal_document  # noqa: E402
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

    def change(self, ctx, degree, name="Curve"):
        command = commands.ChangeDegreeCmd()
        message, done = command.begin(ctx)
        for line in (name, "", str(degree)):
            self.assertFalse(done, message)
            message, done = command.feed(line, ctx)
        self.assertTrue(done, message)
        return message

    def fresh_native(self, path, oid, degree, closed):
        result = subprocess.run(
            [bpy.app.binary_path, "-b", "--factory-startup", "--python-exit-code", "9",
             "--python", __file__, "--", "--verify-native", str(path), str(oid),
             str(degree), str(int(closed))], capture_output=True, text=True, timeout=120)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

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
                    oid = ctx.model.object_id_by_name("Curve")
                    for extension in ("3dm", "narwhal"):
                        path = str(Path(folder) / f"degree.{extension}")
                        if extension == "3dm":
                            self.assertTrue(ctx.model.save(path))
                            reloaded = model.NarwhalModel.load(path)
                        else:
                            self.assertTrue(narwhal_document.save_model(ctx.model, path))
                            reloaded = narwhal_document.load_model(path)
                            self.fresh_native(path, oid, 5, False)
                        saved = list(reloaded.file.Objects)
                        self.assertEqual(len(saved), 1)
                        self.assertEqual(str(saved[0].Attributes.Id), oid)
                        self.assert_curve(saved[0].Geometry, 5, trim)
                        self.assertEqual(kernel.recipe_of(saved[0].Geometry)["kind"], "degree")
                        self.assert_curve(ctx.geom_by_name("Curve"), 5, trim)
                        self.assertEqual(ctx.model.last_save_warnings, [])
                self.assertEqual(ctx.undo.undo_names(), ["ChangeDegree"])
                ctx.undo_last()
                self.assert_curve(ctx.geom_by_name("Curve"), 2, trim)
                self.assertEqual(ctx.undo.undo_names(), [])
                ctx.redo_last()
                self.assert_curve(ctx.geom_by_name("Curve"), 5, trim)
                self.assertEqual(ctx.undo.undo_names(), ["ChangeDegree"])

    def test_closed_rational_nonuniform_native_save_and_curve_repair(self):
        import math
        poles = ((5,2,3),(5,6,3),(1,6,3),(-3,6,3),(-3,2,3),(-3,-2,3),(1,-2,3),(5,-2,3),(5,2,3))
        data = {"ctype": "nurbs", "degree": 2, "poles": poles,
                "weights": [1, math.sqrt(.5), 1, math.sqrt(.5), 1, math.sqrt(.5), 1, math.sqrt(.5), 1],
                "knots": [7,7,9,9,14,14,18,18,23,23]}
        for repair in (False, True):
            with self.subTest(repair=repair), tempfile.TemporaryDirectory() as folder:
                curve = bridge.curve_from_recipe(data)
                master = backend.wire_from_curve(data)
                kernel.register_master(curve, master)
                kernel.record_recipe(curve, backend.native_master_recipe(master))
                document = model.NarwhalModel()
                document.file.Settings.ModelAbsoluteTolerance = .0025
                oid, _ = document.add_object(curve, "Closed", 0)
                if repair:
                    # A real mismatched SDK proxy must be repaired from the master as a
                    # curve, not replaced by an empty surface Brep or demoted.
                    stored = document.file.Objects.FindId(oid).Geometry
                    p = stored.Points[1]
                    stored.Points[1] = r3.Point4d(p.X + .5, p.Y, p.Z, p.W)
                path = Path(folder) / "closed.narwhal"
                self.assertTrue(narwhal_document.save_model(document, path))
                reopened = narwhal_document.load_model(path)
                for doc in (document, reopened):
                    obj = doc.file.Objects.FindId(oid)
                    self.assertIsNotNone(obj)
                    g = obj.Geometry
                    self.assertIsInstance(g, r3.NurbsCurve)
                    self.assertTrue(g.IsValid and g.IsClosed and g.IsRational)
                    self.assertEqual(g.Degree, 2)
                    self.assertEqual((g.Domain.T0, g.Domain.T1), (7,23))
                    self.assertEqual(list(g.Knots), data["knots"])
                    self.assertEqual(doc.file.Settings.ModelAbsoluteTolerance, .0025)
                    self.assertIsNotNone(kernel.master_of(g))
                    self.assertTrue(backend.document_same_open_support(master, kernel.master_of(g)))
                    self.assertIsNotNone(kernel.recipe_of(g))
                    for a, b in zip(g.Points, curve.Points):
                        for x, y in zip((a.X,a.Y,a.Z,a.W), (b.X,b.Y,b.Z,b.W)):
                            self.assertAlmostEqual(x, y, places=12)
                self.assertFalse(any("not kept" in w or "display geometry only" in w
                                     for w in document.last_save_warnings))
                bpy.data.batch_remove(list(bpy.data.objects))
                ctx = commands.NarwhalContext(document)
                ctx.rebuild_display()
                document.before_change = lambda: ctx.undo.recording and ctx.note_change()
                self.assertIn("degree raised 2 -> 5", self.change(ctx, 5, "Closed"))
                self.assertTrue(narwhal_document.save_model(document, path))
                self.fresh_native(path, oid, 5, True)
                raised = narwhal_document.load_model(path).file.Objects.FindId(oid).Geometry
                self.assertIsInstance(raised, r3.NurbsCurve)
                self.assertTrue(raised.IsClosed and raised.IsRational)
                self.assertEqual(raised.Degree, 5)
                self.assertEqual(backend.edge_curves(kernel.master_of(raised))[0]["degree"], 5)
                self.assertEqual(kernel.recipe_of(raised)["kind"], "degree")
                self.assertEqual(ctx.undo.undo_names(), ["ChangeDegree"])
                ctx.undo_last()
                self.assertEqual(ctx.geom_by_name("Closed").Degree, 2)
                ctx.redo_last()
                self.assertEqual(ctx.geom_by_name("Closed").Degree, 5)
                self.assertEqual(ctx.undo.undo_names(), ["ChangeDegree"])

    def test_unverifiable_curve_save_keeps_geometry_and_master(self):
        ctx = self.context()
        oid = ctx.model.object_id_by_name("Curve")
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "refused.narwhal"
            failure = narwhal_document.NarwhalDocumentError(f"master {oid} invalid exact shape")
            with patch.object(narwhal_document, "_validate_in_worker", side_effect=failure):
                with self.assertRaises(narwhal_document.NarwhalDocumentError):
                    narwhal_document.save_model(ctx.model, path)
            self.assertFalse(path.exists())
        self.assert_curve(ctx.geom_by_name("Curve"), 2, None)
        self.assertEqual(ctx.model.object_id_by_name("Curve"), oid)
        self.assertEqual(ctx.undo.undo_names(), [])

    def test_proxy_raise_refusal_and_degree_limit_leave_no_undo(self):
        ctx = self.context()
        oid = ctx.model.object_id_by_name("Curve")
        with patch.object(r3.NurbsCurve, "IncreaseDegree", return_value=False):
            self.assertIn("could not raise", self.change(ctx, 5))
        self.assertIn("25", self.change(ctx, 26))
        self.assertEqual(ctx.undo.undo_names(), [])
        self.assertEqual(ctx.model.object_id_by_name("Curve"), oid)
        self.assert_curve(ctx.geom_by_name("Curve"), 2, None)
        self.assertIn("degree raised 2 -> 25", self.change(ctx, 25))
        self.assert_curve(ctx.geom_by_name("Curve"), 25, None)
        self.assertEqual(ctx.undo.undo_names(), ["ChangeDegree"])

    def test_refusals_change_nothing_and_record_no_undo(self):
        ctx = self.context()
        self.assertIn("lowering", self.change(ctx, 1))
        with patch.object(backend, "increase_degree",
                          side_effect=kernel.KernelError("owned kernel fault")):
            self.assertIn("owned kernel fault", self.change(ctx, 5))
        self.assert_curve(ctx.geom_by_name("Curve"), 2, None)
        self.assertEqual(ctx.undo.undo_names(), [])


if __name__ == "__main__" and "--verify-native" in sys.argv:
    i = sys.argv.index("--verify-native")
    path, oid, degree, closed = sys.argv[i + 1:i + 5]
    reopened = narwhal_document.load_model(path)
    obj = reopened.file.Objects.FindId(oid)
    assert obj is not None
    geometry = obj.Geometry
    assert isinstance(geometry, r3.NurbsCurve)
    assert kernel.master_of(geometry) is None, "candidate must be inert before publication"
    assert narwhal_document.commit_masters(reopened) == 1
    master = kernel.master_of(geometry)
    assert master is not None and backend.is_valid(master)
    assert geometry.IsValid and geometry.IsRational and geometry.IsClosed == bool(int(closed))
    assert geometry.Degree == int(degree)
    assert backend.edge_curves(master)[0]["degree"] == int(degree)
    assert kernel.recipe_of(geometry)["kind"] == "degree"
    assert backend.document_same_open_support(master, backend.wire_from_curve(bridge.curve_recipe(geometry)))
    assert not backend.face_types(master), "curve authority must never become faceted surfaces"
    print("fresh native candidate/publication/master/recipe: PASS")
    sys.exit(0)

if __name__ == "__main__":
    result = unittest.main(argv=[__file__], exit=False, verbosity=2).result
    sys.exit(not result.wasSuccessful())
