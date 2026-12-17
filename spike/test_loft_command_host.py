"""The native Loft command on a real document: exact master, recipe, reload, rollback, Undo (#230).

Run: blender -b --python spike/test_loft_command_host.py
Python is required for the Blender document/history callbacks; exact recipe replay is native.
"""
import math
import json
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
from narwhal3d import bridge, commands, kernel, model, narwhal_document  # noqa: E402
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

    def matrix_context(self, case):
        bpy.data.batch_remove(list(bpy.data.objects))
        ctx = commands.NarwhalContext(model.NarwhalModel())
        r3 = bridge.r3
        if case.startswith("closed-"):
            for index, angle in enumerate((0, math.pi / 2, math.pi, 3 * math.pi / 2)):
                curve = bridge.make_circle((0, 0, 0), 3)
                for transform in (r3.Transform.Rotation(math.pi / 2, r3.Vector3d(1, 0, 0), r3.Point3d(0, 0, 0)),
                                  r3.Transform.Translation(10, 0, 0),
                                  r3.Transform.Rotation(angle, r3.Vector3d(0, 0, 1), r3.Point3d(0, 0, 0))):
                    curve = bridge.transform_geometry(curve, transform)
                ctx.model.add_object(curve, f"Section{index}", 0)
            lines = [f"Style={case.split('-')[1]}", "Closed=Yes", "Section0", "Section1", "Section2", "Section3", ""]
        elif case.startswith("point-"):
            ctx.model.add_object(bridge.make_circle((11, -7, 3), 5), "SectionBase", 0)
            role = case.split('-')[1]
            lines = ["Style=Straight"]
            if role in ("start", "both"):
                lines += ["Point", "11,-7,-9"]
            lines += ["SectionBase"]
            lines += ["Point", "11,-7,15"] if role in ("end", "both") else [""]
        else:
            style = case.split('-')[1]
            for index, (z, radius) in enumerate(((0, 5), (10, 8), (20, 4))):
                curve = bridge.make_circle((0, 0, z), radius)
                if case == "transformed-Straight":
                    curve = bridge.transform_geometry(curve, r3.Transform.Translation(11, -7, 3))
                ctx.model.add_object(curve, f"Section{index}", 0)
            lines = [f"Style={style}", "Section0", "Section1"]
            if case != "transformed-Straight":
                lines += ["Section2"]
            lines += [""]
        ctx.rebuild_display()
        ctx.model.before_change = lambda: ctx.undo.recording and ctx.note_change()
        return ctx, lines

    def check_matrix_geometry(self, geometry, case, expected=None):
        master = kernel.master_of(geometry)
        self.assertIsNotNone(master, case)
        self.assertTrue(backend.is_valid(master), case)
        self.assertIsNone(kernel.honesty_problem(geometry), case)
        solid = case.startswith("closed-") or case == "point-both"
        self.assertEqual(backend.is_airtight(master), solid, case)
        self.assertEqual(backend.solid_count(master), int(solid), case)
        self.assertEqual(len(backend.unique_faces(master)), 1, case)
        recipe = kernel.recipe_of(geometry)
        self.assertIsNotNone(recipe, case)
        replay = backend.from_recipe(recipe)
        self.assertEqual(backend.is_airtight(replay), solid, case)
        self.assertEqual(backend.face_types(replay), backend.face_types(master), case)
        measure = backend.mass_properties(master, solid=False)
        self.assertAlmostEqual(area(replay), measure["area"], delta=1e-5, msg=case)
        if case.startswith("closed-"):
            surface = geometry.Surfaces[0].ToNurbsSurface()
            self.assertTrue(surface.IsClosed(0), case)
            self.assertTrue(surface.IsClosed(1), case)
            if case != "closed-Straight":
                self.assertTrue(surface.IsPeriodic(1), case)
        if case.startswith("point-"):
            surface = geometry.Surfaces[0].ToNurbsSurface()
            for at_start, wanted_z in ((True, -9), (False, 15)):
                if case == "point-both" or case == ("point-start" if at_start else "point-end"):
                    domain = surface.Domain(1)
                    apex = surface.PointAt(surface.Domain(0).T0, domain.T0 if at_start else domain.T1)
                    for actual, wanted in zip((apex.X, apex.Y, apex.Z), (11, -7, wanted_z)):
                        self.assertAlmostEqual(actual, wanted, delta=1e-6)
            self.assertAlmostEqual(measure["area"], math.pi * 5 * 13 * (2 if solid else 1), delta=1e-5)
            self.assertAlmostEqual(measure["area_centroid"][0], 11, delta=1e-6)
            self.assertAlmostEqual(measure["area_centroid"][1], -7, delta=1e-6)
            self.assertAlmostEqual(measure["area_centroid"][2],
                                   {"point-start": -1, "point-end": 7, "point-both": 3}[case], delta=1e-6)
            if solid:
                self.assertAlmostEqual(backend.volume(master), 200 * math.pi, delta=1e-5)
        if case == "transformed-Straight":
            self.assertAlmostEqual(measure["area"], math.pi * 13 * math.sqrt(109), delta=1e-6)
            for actual, wanted in zip(measure["area_centroid"], (11, -7, 3 + 10 * 21 / 39)):
                self.assertAlmostEqual(actual, wanted, delta=1e-6)
        witness = {"area": measure["area"], "centroid": list(measure["area_centroid"]),
                   "face_types": backend.face_types(master)}
        if expected is not None:
            self.assertEqual(witness["face_types"], expected["face_types"])
            self.assertAlmostEqual(witness["area"], expected["area"], delta=1e-5)
            for actual, wanted in zip(witness["centroid"], expected["centroid"]):
                self.assertAlmostEqual(actual, wanted, delta=1e-6)
        return witness

    def fresh_matrix(self, ctx, case, expected, folder):
        witness = Path(folder) / "expected.json"
        witness.write_text(json.dumps(expected))
        for extension in ("3dm", "narwhal"):
            path = Path(folder) / f"matrix.{extension}"
            self.assertTrue(ctx.model.save(str(path)) if extension == "3dm" else narwhal_document.save_model(ctx.model, path))
            child = subprocess.run([bpy.app.binary_path, "-b", "--factory-startup", "--python-exit-code", "1",
                                    "--python", __file__, "--", "--matrix-reopen", str(path), case, str(witness)],
                                   capture_output=True, text=True, timeout=60)
            self.assertEqual(child.returncode, 0, child.stdout + child.stderr)
            self.assertIn("FRESH_MATRIX_GREEN", child.stdout)

    def test_actual_host_closed_point_transformed_matrix(self):
        cases = ([f"open-{style}" for style in bridge.LOFT_STYLES]
                 + [f"closed-{style}" for style in bridge.LOFT_STYLES]
                 + ["point-start", "point-end", "point-both", "transformed-Straight"])
        for case in cases:
            with self.subTest(case=case):
                ctx, lines = self.matrix_context(case)
                before = {str(o.Attributes.Id): o.Geometry.Encode() for o in ctx.model.file.Objects}
                self.assertIn("Created", self.loft(ctx, *lines))
                expected = self.check_matrix_geometry(self.result(ctx), case)
                self.assertEqual(ctx.undo.undo_names(), ["Loft"])
                self.assertEqual(ctx.undo_last(), "Loft")
                self.assertEqual({str(o.Attributes.Id): o.Geometry.Encode() for o in ctx.model.file.Objects}, before)
                self.assertEqual(ctx.redo_last(), "Loft")
                self.check_matrix_geometry(self.result(ctx), case, expected)
                with tempfile.TemporaryDirectory() as folder:
                    self.fresh_matrix(ctx, case, expected, folder)
                print(f"MATRIX_GREEN {case}: Undo/Redo, recipe, .3dm + .narwhal fresh process", flush=True)

    def test_point_apex_roles_have_independent_centroid_oracles(self):
        for case in ("point-start", "point-end", "point-both"):
            with self.subTest(case=case):
                ctx, lines = self.matrix_context(case)
                self.assertIn("Created", self.loft(ctx, *lines))
                self.check_matrix_geometry(self.result(ctx), case)

    def test_moved_loft_master_and_recipe_stay_coherent(self):
        ctx, lines = self.matrix_context("transformed-Straight")
        self.loft(ctx, *lines)
        obj = next(o for o in ctx.model.file.Objects if o.Attributes.Name.startswith("Loft"))
        original = self.check_matrix_geometry(obj.Geometry, "transformed-Straight")
        ctx.begin_undo("MoveLoft")
        ctx.note_change()
        moved = bridge.transform_geometry(obj.Geometry.Duplicate(), bridge.r3.Transform.Translation(2, 4, 6))
        ctx.model.replace_geometry(obj.Attributes.Id, moved)
        ctx.end_undo()
        expected = self.check_matrix_geometry(self.result(ctx), "moved-Straight")
        for actual, previous, offset in zip(expected["centroid"], original["centroid"], (2, 4, 6)):
            self.assertAlmostEqual(actual, previous + offset, delta=1e-6)
        self.assertEqual(ctx.undo.undo_names(), ["MoveLoft", "Loft"])
        self.assertEqual(ctx.undo_last(), "MoveLoft")
        self.check_matrix_geometry(self.result(ctx), "transformed-Straight", original)
        self.assertEqual(ctx.redo_last(), "MoveLoft")
        self.check_matrix_geometry(self.result(ctx), "moved-Straight", expected)
        with tempfile.TemporaryDirectory() as folder:
            self.fresh_matrix(ctx, "moved-Straight", expected, folder)

    def test_historical_gate34_recipes_replay_history_and_fresh_save(self):
        fixture = json.loads((ROOT / "spike/data/loft_gate34_recipes.json").read_text())
        self.assertEqual(fixture["provenance"]["commit"], "49d7f710aad46325290d54e21e223d31e8630210")
        self.assertEqual(len(fixture["cases"]), 5)
        for row in fixture["cases"]:
            with self.subTest(case=row["case"]):
                case = row["case"]
                with tempfile.TemporaryDirectory() as folder:
                    # Raw historical encoded document geometry: load must rebuild its master,
                    # not borrow the process-local master produced by this test.
                    raw = bridge.r3.File3dm()
                    geometry = bridge.r3.CommonObject.Decode(row["geometry"])
                    attributes = bridge.r3.ObjectAttributes()
                    attributes.Name = "LoftHistorical"
                    raw.Objects.AddBrep(geometry, attributes)
                    path = str(Path(folder) / "historical.3dm")
                    self.assertTrue(raw.Write(path, 8))
                    loaded = model.NarwhalModel.load(path)
                    geometry = next(iter(loaded.file.Objects)).Geometry
                    self.assertEqual(kernel.recipe_of(geometry), row["recipe"])
                    expected = self.check_matrix_geometry(geometry, case)
                    replay = backend.from_recipe(row["recipe"])
                    self.assertAlmostEqual(area(replay), expected["area"], delta=1e-5)
                    bpy.data.batch_remove(list(bpy.data.objects))
                    ctx = commands.NarwhalContext(model.NarwhalModel())
                    ctx.model.before_change = lambda: ctx.undo.recording and ctx.note_change()
                    ctx.begin_undo("HistoricalLoft")
                    ctx.add_geometry(geometry, "Loft")
                    ctx.end_undo()
                    self.assertEqual(ctx.undo.undo_names(), ["HistoricalLoft"])
                    self.assertEqual(ctx.undo_last(), "HistoricalLoft")
                    self.assertEqual(ctx.model.object_count(), 0)
                    self.assertEqual(ctx.redo_last(), "HistoricalLoft")
                    self.check_matrix_geometry(self.result(ctx), case, expected)
                    self.fresh_matrix(ctx, case, expected, folder)
                print(f"HISTORICAL_GREEN {case}: legacy recipe, Undo/Redo, both fresh formats", flush=True)

    def test_closed_point_transformed_publication_rollback(self):
        for case in ("closed-Normal", "point-both", "transformed-Straight"):
            with self.subTest(case=case):
                ctx, lines = self.matrix_context(case)
                oid, _ = ctx.model.add_object(bridge.make_box((0, 0, 0), (2, 3, 0), 4), "Part", 0)
                ctx.model.replace_geometry(oid, bridge.make_box((30, 0, 0), (32, 3, 0), 4))
                handle = kernel.object_master_handle(oid)
                entry = kernel.master_store_entry(ctx.model.file.Objects.FindId(oid).Geometry)
                before = {str(o.Attributes.Id) for o in ctx.model.file.Objects}
                scopes = kernel.master_store().open_rollbacks()
                add = ctx.add_geometry

                def add_then_fail(*args, **kwargs):
                    add(*args, **kwargs)
                    raise RuntimeError("matrix publication fault")

                with patch.object(ctx, "add_geometry", side_effect=add_then_fail):
                    with self.assertRaises(Exception) as caught:
                        self.loft(ctx, *lines)
                self.assertIsInstance(caught.exception, RuntimeError)
                self.assertEqual(str(caught.exception), "matrix publication fault")
                self.assertEqual({str(o.Attributes.Id) for o in ctx.model.file.Objects}, before)
                self.assertEqual(kernel.object_master_handle(oid), handle)
                self.assertEqual(kernel.master_store_entry(ctx.model.file.Objects.FindId(oid).Geometry), entry)
                self.assertEqual(kernel.master_store().open_rollbacks(), scopes)
                self.assertEqual(ctx.undo.undo_names(), [])
                self.assertFalse(ctx.undo.recording)
                self.assertIn("Created", self.loft(ctx, *lines))
                self.check_matrix_geometry(self.result(ctx), case)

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
    if "--matrix-reopen" in sys.argv:
        index = sys.argv.index("--matrix-reopen")
        path, case, witness = sys.argv[index + 1:index + 4]
        if path.endswith(".narwhal"):
            loaded = narwhal_document.load_model(path)
            narwhal_document.commit_masters(loaded)
        else:
            loaded = model.NarwhalModel.load(path)
        geometry = next(o.Geometry for o in loaded.file.Objects if o.Attributes.Name.startswith("Loft"))
        LoftCommandHost().check_matrix_geometry(geometry, case, json.loads(Path(witness).read_text()))
        print("FRESH_MATRIX_GREEN")
        sys.exit(0)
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
    result = unittest.main(argv=([__file__, *sys.argv[sys.argv.index("--") + 1:]]
                                 if "--" in sys.argv else [__file__]), exit=False, verbosity=2).result
    sys.exit(not result.wasSuccessful())
