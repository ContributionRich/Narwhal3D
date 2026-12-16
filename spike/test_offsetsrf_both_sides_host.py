"""OffsetSrf BothSides on a real document: offsets, exact solid, replay, refusals, Undo (#463).

Run: blender -b --python spike/test_offsetsrf_both_sides_host.py
Python is required for the Blender document and history callbacks; geometry stays native.
"""
import math
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

import bpy

ROOT = Path(__file__).resolve().parents[1]
package = types.ModuleType("narwhal3d")
package.__path__ = [str(ROOT / "narwhal3d")]
sys.modules.setdefault("narwhal3d", package)
from narwhal3d import bridge, commands, kernel, model  # noqa: E402
from narwhal3d.kernel import occt_backend as backend  # noqa: E402

CYLINDER_FACES = {"CYLINDER": 2, "PLANE": 2}


def plane():
    made = bridge.make_planar_srf([bridge.make_rectangle((0, 0, 0), (10, 10, 0))])
    return made[0] if isinstance(made, (list, tuple)) else made


def cylinder():
    """The open side face of a cylinder: radius 5, height 10, a rational surface."""
    return bridge.make_revolve(bridge.make_line((5, 0, 0), (5, 0, 10)), (0, 0, 0), (0, 0, 1))


class OffsetSrfBothSidesHost(unittest.TestCase):
    def setUp(self):
        sticky = commands.OffsetSrfCmd._sticky_distance
        self.addCleanup(sticky.__setitem__, 0, sticky[0])

    def context(self, geometry):
        bpy.data.batch_remove(list(bpy.data.objects))
        ctx = commands.NarwhalContext(model.NarwhalModel())
        ctx.model.add_object(geometry, "Source", 0)
        ctx.rebuild_display()
        # As in the app: any table change captures the open record first.
        ctx.model.before_change = lambda: ctx.undo.recording and ctx.note_change()
        # openNURBS caches a brep's solid flag on first query and archives it; settle it
        # so that encodings compare geometry only.
        self.assertFalse(ctx.geom_by_name("Source").IsSolid)
        return ctx

    def offset(self, ctx, distance, *options):
        command = commands.OffsetSrfCmd()
        ctx.begin_undo(command.name)
        self.addCleanup(ctx.undo.abandon)
        message, done = command.begin(ctx)
        for line in ("Source", "BothSides=Yes", *options, f"Distance={distance}", ""):
            self.assertFalse(done, message)
            message, done = command.feed(line, ctx)
        self.assertTrue(done, message)
        ctx.end_undo()
        return message

    def names(self, ctx):
        return sorted(o.Attributes.Name for o in ctx.model.file.Objects)

    def shape(self, ctx):
        """Recipe and exact control net. Bytes differ after Undo: openNURBS archives how
        often an object's user data was copied."""
        geometry = ctx.geom_by_name("Source")
        surface = geometry.Faces[0].ToNurbsSurface()
        net = [(p.X, p.Y, p.Z, p.W) for p in (surface.Points.GetControlPoint(i, j) for i in
               range(surface.Points.CountU) for j in range(surface.Points.CountV))]
        return kernel.recipe_of(geometry), net, list(surface.KnotsU), list(surface.KnotsV)

    def results(self, document):
        return [o.Geometry for o in document.file.Objects if o.Attributes.Name != "Source"]

    def assert_solid(self, geometry, faces, volume):
        master = kernel.master_of(geometry)
        self.assertIsNotNone(master)
        self.assertIsNone(kernel.honesty_problem(geometry))
        self.assertTrue(backend.is_valid(master))
        self.assertTrue(backend.is_airtight(master))
        self.assertEqual(backend.face_types(master), faces)
        self.assertAlmostEqual(backend.volume(master), volume, places=6)

    def test_surfaces_lie_at_both_signed_distances(self):
        for source, measure, wanted in (
                (plane, lambda p: p.Z, (2.0, -2.0)),
                (cylinder, lambda p: math.hypot(p.X, p.Y), (7.0, 3.0))):
            with self.subTest(source=source.__name__):
                ctx = self.context(source())
                self.offset(ctx, 2, "Solid=No", "DeleteInput=No")
                results = self.results(ctx.model)
                self.assertEqual(len(results), 2)
                found = []
                for geometry in results:
                    surface = geometry.Faces[0].ToNurbsSurface()
                    u, v = surface.Domain(0), surface.Domain(1)
                    values = [measure(surface.PointAt(u.T0 + (u.T1 - u.T0) * i / 12,
                                                      v.T0 + (v.T1 - v.T0) * j / 4))
                              for i in range(13) for j in range(5)]
                    self.assertLess(max(values) - min(values), 1e-2)
                    found.append(sum(values) / len(values))
                for value, want in zip(sorted(found), sorted(wanted), strict=True):
                    self.assertAlmostEqual(value, want, delta=1e-2)

    def test_solid_is_airtight_exact_and_survives_replay_reload_and_one_undo(self):
        for source, faces, volume in (
                (plane, {"PLANE": 6}, 400.0),
                (cylinder, CYLINDER_FACES, math.pi * (49 - 9) * 10)):
            with self.subTest(source=source.__name__):
                ctx = self.context(source())
                before = self.shape(ctx)
                self.offset(ctx, 2, "Solid=Yes", "DeleteInput=Yes")
                after = self.names(ctx)
                self.assertEqual(len(after), 1)
                self.assertNotIn("Source", after)
                geometry = self.results(ctx.model)[0]
                self.assert_solid(geometry, faces, volume)

                replayed = backend.from_recipe(kernel.recipe_of(geometry))
                self.assertTrue(backend.is_airtight(replayed))
                self.assertEqual(backend.face_types(replayed), faces)
                self.assertAlmostEqual(backend.volume(replayed), volume, places=6)
                with tempfile.TemporaryDirectory() as folder:
                    path = str(Path(folder) / "offset.3dm")
                    self.assertTrue(ctx.model.save(path))
                    saved = self.results(model.NarwhalModel.load(path))
                    self.assertEqual(len(saved), 1)
                    self.assert_solid(saved[0], faces, volume)

                # Deleting the input and adding the solid are ONE record.
                self.assertEqual(ctx.undo.undo_names(), ["OffsetSrf"])
                ctx.undo_last()
                self.assertEqual(self.names(ctx), ["Source"])
                self.assertEqual(self.shape(ctx), before)
                ctx.redo_last()
                self.assertEqual(self.names(ctx), after)
                self.assert_solid(self.results(ctx.model)[0], faces, volume)

    def test_two_surfaces_and_the_deleted_input_are_one_undo(self):
        ctx = self.context(plane())
        self.offset(ctx, 2, "Solid=No", "DeleteInput=Yes")
        after = self.names(ctx)
        self.assertEqual(len(after), 2)
        self.assertEqual(ctx.undo.undo_names(), ["OffsetSrf"])
        ctx.undo_last()
        self.assertEqual(self.names(ctx), ["Source"])
        ctx.redo_last()
        self.assertEqual(self.names(ctx), after)

    def assert_refused(self, ctx, reason, *args):
        before = ctx.geom_by_name("Source").Encode()
        self.assertIn(reason, self.offset(ctx, *args))
        self.assertEqual(self.names(ctx), ["Source"])
        self.assertEqual(ctx.geom_by_name("Source").Encode(), before)
        self.assertEqual(ctx.undo.undo_names(), [])

    def test_second_side_refusal_changes_nothing(self):
        # +6 from a radius 5 cylinder builds; -6 would pass its axis.
        self.assert_refused(self.context(cylinder()), "radius of curvature",
                            6, "Solid=No", "DeleteInput=Yes")
        ctx = self.context(cylinder())
        build, sides = bridge.offset_surface_solid, []

        def second_side_fails(geometry, distance):
            sides.append(distance)
            if len(sides) == 2:
                raise ValueError("owned second-side fault")
            return build(geometry, distance)

        with patch.object(bridge, "offset_surface_solid", side_effect=second_side_fails):
            self.assert_refused(ctx, "owned second-side fault", 2, "Solid=Yes", "DeleteInput=Yes")
        self.assertEqual(sides, [2.0, -2.0])

    def test_union_refusal_changes_nothing(self):
        ctx = self.context(plane())
        with patch.object(bridge, "boolean_occt", return_value=None) as union:
            self.assert_refused(ctx, "could not unite both offset sides",
                                2, "Solid=Yes", "DeleteInput=Yes")
        union.assert_called_once()


if __name__ == "__main__":
    result = unittest.main(argv=[__file__], exit=False, verbosity=2).result
    sys.exit(not result.wasSuccessful())
