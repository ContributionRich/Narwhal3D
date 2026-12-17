"""The native Loft command on a real document: exact master, recipe, reload, rollback, Undo (#230).

Run: blender -b --python spike/test_loft_command_host.py
Python is required for the Blender document and history callbacks; geometry stays native.
"""
import math
import subprocess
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


def area(shape):
    return backend.mass_properties(shape, solid=False)["area"]


class LoftCommandHost(unittest.TestCase):
    def context(self):
        bpy.data.batch_remove(list(bpy.data.objects))
        ctx = commands.NarwhalContext(model.NarwhalModel())
        # Not C: that abbreviates the Closed option.
        for name, z, radius in (("A", 0, 5), ("B", 10, 8), ("SectionTop", 20, 4)):
            ctx.model.add_object(bridge.make_circle((0, 0, z), radius), name, 0)
        ctx.rebuild_display()
        # As in the app: any table change captures the open record first.
        ctx.model.before_change = lambda: ctx.undo.recording and ctx.note_change()
        return ctx

    def sources(self, ctx):
        """Exact control nets. Encoded bytes also archive how often a curve was copied."""
        nets = []
        for name in ("A", "B", "SectionTop"):
            curve = ctx.geom_by_name(name).ToNurbsCurve()
            points = [curve.Points[i] for i in range(len(curve.Points))]
            nets.append(([(p.X, p.Y, p.Z, p.W) for p in points], list(curve.Knots)))
        return nets

    def loft(self, ctx, *lines):
        command = commands.LoftCmd()
        try:
            message, done = command.begin(ctx)
            for line in lines:
                self.assertFalse(done, message)
                message, done = command.feed(line, ctx)
        except commands.native_command.CommandError as exc:
            self.fail(f"first effect after document edits must not require retry: {exc}")
        self.assertTrue(done, message)
        return message

    def result(self, ctx, message=None):
        made = [o for o in ctx.model.file.Objects if o.Attributes.Name.startswith("Loft")]
        self.assertEqual(len(made), 1, message)
        return made[0].Geometry

    def assert_master(self, geometry, expected):
        """The same exact topology, area and openness as the kernel route's own result."""
        master = kernel.master_of(geometry)
        self.assertIsNotNone(master)
        self.assertIsNone(kernel.honesty_problem(geometry))
        self.assertTrue(backend.is_valid(master))
        self.assertEqual(backend.face_types(master), backend.face_types(expected))
        self.assertEqual(backend.is_airtight(master), backend.is_airtight(expected))
        self.assertAlmostEqual(area(master), area(expected), places=9)

    def test_straight_loft_is_an_exact_open_surface(self):
        ctx = self.context()
        message = self.loft(ctx, "Style=Straight", "A", "B", "")
        self.assertIn("(Straight, 2 curves)", message)
        master = kernel.master_of(self.result(ctx, message))
        self.assertFalse(backend.is_airtight(master), "a loft has no end caps")
        self.assertEqual(len(backend.unique_faces(master)), 1)
        self.assertAlmostEqual(area(master), math.pi * 13 * math.sqrt(109), places=6)

    def test_every_route_keeps_the_kernel_topology_recipe_reload_and_one_undo(self):
        point = (0.0, 0.0, 30.0)
        for lines, names, options in (
                (("A", "B", "SectionTop", ""), ("A", "B", "SectionTop"), {"style": "Normal"}),
                (("Style=Loose", "A", "B", "SectionTop", ""), ("A", "B", "SectionTop"), {"style": "Loose"}),
                (("A", "B", "Point", "0,0,30"), "AB", {"style": "Normal", "end_point": point})):
            with self.subTest(lines=lines):
                ctx = self.context()
                sources = self.sources(ctx)
                expected = kernel.master_of(bridge.loft_brep(
                    [ctx.geom_by_name(n) for n in names], **options))
                message = self.loft(ctx, *lines)
                geometry = self.result(ctx, message)
                self.assert_master(geometry, expected)
                recipe = kernel.recipe_of(geometry)
                self.assertIsNotNone(recipe)
                self.assertEqual(backend.face_types(backend.from_recipe(recipe)),
                                 backend.face_types(expected))
                self.assertEqual(self.sources(ctx), sources)
                with tempfile.TemporaryDirectory() as folder:
                    path = str(Path(folder) / "loft.3dm")
                    self.assertTrue(ctx.model.save(path))
                    reloaded = model.NarwhalModel.load(path)
                    saved = [o for o in reloaded.file.Objects
                             if o.Attributes.Name.startswith("Loft")]
                    self.assertEqual(len(saved), 1)
                    self.assert_master(saved[0].Geometry, expected)
                self.assertEqual(ctx.undo.undo_names(), ["Loft"])
                self.assertEqual(ctx.undo_last(), "Loft")
                self.assertEqual(ctx.model.object_count(), 3)
                self.assertEqual(ctx.redo_last(), "Loft")
                self.assertEqual(ctx.model.object_count(), 4)
                self.assert_master(self.result(ctx), expected)

    def test_first_effect_after_document_change_and_exact_master_rollback(self):
        for fault in (False, True):
            with self.subTest(fault=fault):
                ctx = self.context()
                oid, _ = ctx.model.add_object(bridge.make_box((0, 0, 0), (2, 3, 0), 4), "Part", 0)
                ctx.model.replace_geometry(oid, bridge.make_box((20, 0, 0), (22, 3, 0), 4))
                expected = kernel.object_master_handle(oid)
                entry = kernel.master_store_entry(ctx.model.file.Objects.FindId(oid).Geometry)
                ids = {str(o.Attributes.Id) for o in ctx.model.file.Objects}
                store = kernel.master_store()
                rollbacks = store.open_rollbacks()
                real_add = ctx.add_geometry

                def add_then_fail(*args, **kwargs):
                    real_add(*args, **kwargs)
                    raise RuntimeError("owned publication fault")

                with patch.object(ctx, "add_geometry", side_effect=add_then_fail if fault else real_add):
                    if fault:
                        with self.assertRaises(Exception) as caught:
                            self.loft(ctx, "A", "B", "")
                        self.assertIsInstance(caught.exception, RuntimeError)
                        self.assertEqual(str(caught.exception), "owned publication fault")
                    else:
                        self.assertIn("Created", self.loft(ctx, "A", "B", ""))
                self.assertEqual(store.open_rollbacks(), rollbacks)
                self.assertEqual(kernel.object_master_handle(oid), expected)
                self.assertEqual(kernel.master_store_entry(ctx.model.file.Objects.FindId(oid).Geometry), entry)
                self.assertFalse(ctx.undo.recording)
                if fault:
                    self.assertEqual({str(o.Attributes.Id) for o in ctx.model.file.Objects}, ids)
                    self.assertEqual(ctx.undo.undo_names(), [])
                else:
                    self.assertEqual(ctx.undo.undo_names(), ["Loft"])
                    ctx.undo_last()
                    self.assertEqual({str(o.Attributes.Id) for o in ctx.model.file.Objects}, ids)
                    ctx.redo_last()
                    self.assertEqual(kernel.object_master_handle(oid), expected)

    def test_save_reopens_exactly_in_a_fresh_process(self):
        ctx = self.context()
        self.loft(ctx, "Style=Straight", "A", "B", "")
        with tempfile.TemporaryDirectory() as folder:
            path = str(Path(folder) / "fresh.3dm")
            self.assertTrue(ctx.model.save(path))
            child = subprocess.run([bpy.app.binary_path, "-b", "--factory-startup",
                                    "--python-exit-code", "1", "--python", __file__,
                                    "--", "--reopen", path], capture_output=True, text=True, timeout=60)
            self.assertEqual(child.returncode, 0, child.stdout + child.stderr)
            self.assertIn("FRESH_LOFT_GREEN", child.stdout)

    def test_kernel_refusal_changes_nothing(self):
        ctx = self.context()
        with patch.object(bridge, "loft_brep", side_effect=RuntimeError("owned kernel fault")):
            self.assertEqual(self.loft(ctx, "A", "B", ""), "Loft failed: owned kernel fault")
        self.assertEqual(ctx.model.object_count(), 3)
        self.assertEqual(ctx.undo.undo_names(), [])

    def test_failed_publication_is_rolled_back(self):
        ctx = self.context()
        sources = self.sources(ctx)
        add = ctx.add_geometry

        def add_then_fail(*args, **kwargs):
            add(*args, **kwargs)
            raise RuntimeError("owned publication fault")

        with patch.object(ctx, "add_geometry", side_effect=add_then_fail):
            with self.assertRaisesRegex(RuntimeError, "owned publication fault"):
                self.loft(ctx, "A", "B", "")
        self.assertEqual(ctx.model.object_count(), 3)
        self.assertEqual(self.sources(ctx), sources)
        self.assertEqual(ctx.undo.undo_names(), [])
        self.assertFalse(ctx.undo.recording)
        # The same document still lofts, as one record.
        self.loft(ctx, "A", "B", "")
        self.assertEqual(ctx.undo.undo_names(), ["Loft"])


if __name__ == "__main__":
    if "--reopen" in sys.argv:
        loaded = model.NarwhalModel.load(sys.argv[sys.argv.index("--reopen") + 1])
        geometry = next(o.Geometry for o in loaded.file.Objects if o.Attributes.Name.startswith("Loft"))
        master = kernel.master_of(geometry)
        assert master is not None and backend.is_valid(master)
        assert not backend.is_airtight(master)
        assert len(backend.unique_faces(master)) == 1
        assert abs(area(master) - math.pi * 13 * math.sqrt(109)) < 1e-6
        assert kernel.honesty_problem(geometry) is None
        assert kernel.recipe_of(geometry) is not None
        print("FRESH_LOFT_GREEN")
        sys.exit(0)
    result = unittest.main(argv=[__file__], exit=False, verbosity=2).result
    sys.exit(not result.wasSuccessful())
