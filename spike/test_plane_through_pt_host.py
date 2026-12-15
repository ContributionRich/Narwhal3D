"""PlaneThroughPt in the actual document: NarwhalContext, Undo/Redo, save and reopen.

Python is required only for the Blender/document/history callbacks; the plane fit
runs in Rust (pure_core plane_fit) and the face is exact OCCT/openNURBS geometry.
"""
import math
import os
import sys
import tempfile
import types
import unittest
from pathlib import Path

import bpy
import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
package = types.ModuleType("narwhal3d")
package.__path__ = [str(ROOT / "narwhal3d")]
sys.modules.setdefault("narwhal3d", package)
from narwhal3d import analysis, commands, kernel, model  # noqa: E402

# z = 1 + 0.2x - 0.2y: the least-squares plane is exact, normal ~ (-0.2, 0.2, 1).
TILTED = [(0.0, 0.0, 1.0), (1.0, 0.0, 1.2), (0.0, 1.0, 0.8), (1.0, 1.0, 1.0)]
NORMAL = tuple(c / math.sqrt(1.08) for c in (-0.2, 0.2, 1.0))


def _normal(geom):
    face = geom.Faces[0].UnderlyingSurface()
    u, v = 0.5 * (face.Domain(0).T0 + face.Domain(0).T1), 0.5 * (face.Domain(1).T0 + face.Domain(1).T1)
    n = face.NormalAt(u, v)
    length = math.sqrt(n.X * n.X + n.Y * n.Y + n.Z * n.Z)
    return (n.X / length, n.Y / length, n.Z / length)


def _exact_area(geom):
    """Exact OCCT area of the planar face. A tilted plane is a TRIMMED face, which the
    untrimmed-NURBS quadrature in `analysis.surface_area` refuses by name (#567)."""
    mp = analysis.exact_mass(geom, solid=False)
    if mp is None:
        raise AssertionError("plane has no exact shape to measure")
    return mp["area"]


class PlaneThroughPtDocument(unittest.TestCase):
    def context(self):
        bpy.data.batch_remove(list(bpy.data.objects))
        ctx = commands.NarwhalContext(model.NarwhalModel())
        names = [ctx.add_geometry(r3.Point(r3.Point3d(*p)), "Point")[1] for p in TILTED]
        ctx.undo.clear()
        return ctx, names

    def run_command(self, ctx, names):
        command = type(commands.COMMANDS["planethroughpt"])()
        command.args = [names]
        ctx.begin_undo("PlaneThroughPt")
        try:
            return command.execute(ctx)
        finally:
            ctx.end_undo()

    def assert_exact_plane(self, geom):
        self.assertIsInstance(geom, r3.Brep)
        self.assertEqual(kernel.face_summary(geom), (1, 1))
        self.assertFalse(kernel.looks_tessellated(geom))
        self.assertIsNone(kernel.honesty_problem(geom))
        n = _normal(geom)
        self.assertLess(min(math.dist(n, NORMAL), math.dist(n, tuple(-c for c in NORMAL))), 1e-9)
        # Every input point lies on the exact fitted plane.
        face = geom.Faces[0].UnderlyingSurface()
        origin = face.PointAt(0.5 * (face.Domain(0).T0 + face.Domain(0).T1), 0.5 * (face.Domain(1).T0 + face.Domain(1).T1))
        for p in TILTED:
            offset = sum((p[i] - (origin.X, origin.Y, origin.Z)[i]) * n[i] for i in range(3))
            self.assertLess(abs(offset), 1e-9)

    def test_document_command_undo_redo_save_reopen(self):
        ctx, names = self.context()
        message, done = self.run_command(ctx, names)
        self.assertTrue(done)
        self.assertIn("Created", message)
        self.assertEqual(ctx.model.object_count(), len(TILTED) + 1)
        plane_name = message.split()[1]
        geom = ctx.geom_by_name(plane_name)
        self.assert_exact_plane(geom)
        area = _exact_area(geom)

        self.assertEqual(ctx.undo.undo_names(), ["PlaneThroughPt"])
        self.assertEqual(ctx.undo_last(), "PlaneThroughPt")
        self.assertIsNone(ctx.geom_by_name(plane_name))
        self.assertEqual(ctx.model.object_count(), len(TILTED))
        self.assertEqual(ctx.redo_last(), "PlaneThroughPt")
        self.assert_exact_plane(ctx.geom_by_name(plane_name))

        with tempfile.TemporaryDirectory(prefix="planethroughpt-") as tmp:
            path = os.path.join(tmp, "plane.3dm")
            self.assertTrue(ctx.model.save(path))
            reopened = model.NarwhalModel.load(path)
        planes = [o.Geometry for o in reopened.file.Objects if isinstance(o.Geometry, r3.Brep)]
        self.assertEqual(len(planes), 1)
        self.assert_exact_plane(planes[0])
        self.assertLess(abs(_exact_area(planes[0]) - area), 1e-9)

    def test_refusal_leaves_document_and_history_unchanged(self):
        ctx, names = self.context()
        message, done = self.run_command(ctx, names[:2])
        self.assertTrue(done)
        self.assertIn("PlaneThroughPt", message)
        self.assertNotIn("Created", message)
        self.assertEqual(ctx.model.object_count(), len(TILTED))
        self.assertEqual(ctx.undo.undo_names(), [])


if __name__ == "__main__":
    result = unittest.main(argv=[sys.argv[0]], exit=False).result
    if not result.wasSuccessful():
        raise RuntimeError("PlaneThroughPt document checks failed")
