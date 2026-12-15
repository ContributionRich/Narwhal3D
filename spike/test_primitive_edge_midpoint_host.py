"""Rectangle and Plane EdgeMidpoint in the actual document (#450).

Drives the production NarwhalContext under Blender: typed points through the real
command flow, exact corners from the Rust solver, one Undo/Redo step, and a
NarwhalModel save and reopen. Python is only the Blender/document/history boundary.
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
from narwhal3d import analysis, commands, cplane, kernel, model  # noqa: E402

# M=(0,0,0), E=(5,0,0), S on +Y or -Y: a 10 x 3 rectangle with M mid-edge.
FEEDS = ["EdgeMidpoint", "0,0,0", "5,0,0"]
CORNERS = {
    "2,3,0": {(-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (5.0, 3.0, 0.0), (-5.0, 3.0, 0.0)},
    "2,-3,0": {(-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (5.0, -3.0, 0.0), (-5.0, -3.0, 0.0)},
}


def _round(points):
    return {tuple(round(c, 12) + 0.0 for c in p) for p in points}


class EdgeMidpointDocument(unittest.TestCase):
    def context(self):
        bpy.data.batch_remove(list(bpy.data.objects))
        ctx = commands.NarwhalContext(model.NarwhalModel())
        ctx.active_cplane = lambda: cplane.WORLD_TOP
        return ctx

    def drive(self, ctx, key, side):
        command = type(commands.COMMANDS[key])()
        ctx.begin_undo(command.name)
        try:
            message, done = command.begin(ctx)
            for text in FEEDS + [side]:
                if done:
                    break
                message, done = command.feed(text, ctx)
        finally:
            ctx.end_undo()
        self.assertTrue(done, message)
        return message

    def only_geometry(self, ctx):
        objects = list(ctx.model.file.Objects)
        self.assertEqual(len(objects), 1)
        return objects[0].Attributes.Name, objects[0].Geometry

    def rectangle_corners(self, geom):
        self.assertIsInstance(geom, r3.Curve)
        self.assertTrue(geom.IsClosed)
        self.assertTrue(geom.IsPlanar())
        nurbs = geom.ToNurbsCurve()
        self.assertEqual(nurbs.Degree, 1)
        points = [nurbs.Points[i] for i in range(len(nurbs.Points))]
        return _round((p.X / p.W, p.Y / p.W, p.Z / p.W) for p in points)

    def plane_corners(self, geom):
        self.assertIsInstance(geom, r3.Brep)
        self.assertEqual(kernel.face_summary(geom), (1, 1))
        self.assertFalse(kernel.looks_tessellated(geom))
        self.assertIsNone(kernel.honesty_problem(geom))
        return _round((geom.Vertices[i].Location.X, geom.Vertices[i].Location.Y,
                       geom.Vertices[i].Location.Z) for i in range(len(geom.Vertices)))

    def check_history_and_reopen(self, ctx, name, corners_of, want):
        self.assertEqual(len(ctx.undo.undo_names()), 1)
        ctx.undo_last()
        self.assertEqual(ctx.model.object_count(), 0)
        ctx.redo_last()
        self.assertEqual(corners_of(ctx.geom_by_name(name)), want)
        with tempfile.TemporaryDirectory(prefix="edge-midpoint-") as tmp:
            path = os.path.join(tmp, "edge.3dm")
            self.assertTrue(ctx.model.save(path))
            reopened = model.NarwhalModel.load(path)
        geoms = [o.Geometry for o in reopened.file.Objects]
        self.assertEqual(len(geoms), 1)
        self.assertEqual(corners_of(geoms[0]), want)
        return geoms[0]

    def test_rectangle_edge_midpoint_both_sides(self):
        for side, want in CORNERS.items():
            with self.subTest(side=side):
                ctx = self.context()
                self.assertIn("Created Rectangle", self.drive(ctx, "rectangle", side))
                name, geom = self.only_geometry(ctx)
                self.assertEqual(self.rectangle_corners(geom), want)
                self.check_history_and_reopen(ctx, name, self.rectangle_corners, want)

    def test_plane_edge_midpoint_exact_face_both_sides(self):
        for side, want in CORNERS.items():
            with self.subTest(side=side):
                ctx = self.context()
                self.drive(ctx, "plane", side)
                name, geom = self.only_geometry(ctx)
                self.assertEqual(self.plane_corners(geom), want)
                self.assertLess(abs(analysis.surface_area(geom) - 30.0), 1e-9)
                back = self.check_history_and_reopen(ctx, name, self.plane_corners, want)
                self.assertLess(abs(analysis.surface_area(back) - 30.0), 1e-9)

    def test_degenerate_side_point_refuses_without_history(self):
        ctx = self.context()
        command = type(commands.COMMANDS["plane"])()
        ctx.begin_undo(command.name)
        try:
            command.begin(ctx)
            for text in FEEDS + ["7,0,0"]:
                message, _done = command.feed(text, ctx)
        finally:
            ctx.end_undo()
        self.assertEqual(ctx.model.object_count(), 0)
        self.assertEqual(ctx.undo.undo_names(), [])
        self.assertTrue(message)
        self.assertNotIn("Created", message)


if __name__ == "__main__":
    result = unittest.main(argv=[sys.argv[0]], exit=False).result
    if not result.wasSuccessful():
        raise RuntimeError("Rectangle/Plane EdgeMidpoint document checks failed")
