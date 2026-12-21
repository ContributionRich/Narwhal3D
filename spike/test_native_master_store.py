"""The native master/recipe store is the AUTHORITY for exact masters, under one Undo.

application_core (`master_store.rs`) owns, per master key, the exact OCCT BinTools bytes,
their SHA256, the wrapper type and the recipe tree, AND which document object is bound to
which master handle (key, generation). There is no Python master registry: Python holds
handles and a decoded-shape cache keyed by the exact handle. The Undo history takes each
record payload's native copy-on-write capture of entries and bindings itself (a pre-command
baseline brings its command's rollback scope), so Undo/Redo restores the exact master even
after the decoded cache AND the live native entry are gone. There is no other restore route.

Proven on a real producer -- box MINUS cylinder, 7 faces {PLANE:6, CYLINDER:1} -- through
boolean -> Undo -> Redo -> Undo -> save -> reload -> STEP.

Object bindings are populated by PRODUCTION paths only (`model.py` table hooks, snapshots,
native-edit projection, Undo/Redo restore; `narwhal_document.commit_masters` on reload):
`ProductionBindingTests` drives commands -- BooleanDifference, Rotate, Copy/Paste, Cut,
Undo, Redo -- and save -> a NEW process -> reload, and never calls a bind function itself.

Run: python3.13 <this> [--mutations]   (or under blender -b ... --python <this> -- --mutations)
"""
from pathlib import Path
import gc
import hashlib
import json
import subprocess
import uuid
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d import bridge, kernel, narwhal_document as doc  # noqa: E402
from narwhal3d import commands, library_geometry, state  # noqa: E402
from narwhal3d import model as model_module  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402


def published(model=None):
    """`model` as THE application document (`AppState.set_model`), the only model whose
    objects own process-wide bindings."""
    model = model or NarwhalModel()
    state.app_state.set_model(model)
    return model


def summary(shape):
    return (round(ob.volume(shape), 9), dict(ob.face_types(shape)), ob.is_airtight(shape))


def x_range(shape):
    return tuple(bound[0] for bound in ob.tight_bbox(shape))



class History:
    """The real Undo history over a bare model: each step is one record whose payloads
    the native history captures; Undo/Redo restore through those captures only."""

    def __init__(self, model):
        from narwhal3d import undo
        self.model, self.stack = model, undo.UndoStack()

    def step(self, name, change):
        self.stack.begin(name)
        self.stack.capture(self.model.snapshot())
        result = change()
        self.stack.end()
        return result

    def undo(self):
        return self.stack.undo(self.model.snapshot(), restore=self.model.restore).name

    def redo(self):
        return self.stack.redo(self.model.snapshot(), restore=self.model.restore).name


def drilled_box():
    box = bridge.make_box((0, 0, 0), (10, 10, 0), 10)
    return bridge.boolean_brep(box, bridge.make_cylinder((3, 5, -1), 1, 12), 'DIFFERENCE')


class ImmutableMasterRegistrationTests(unittest.TestCase):
    def test_circular_extrusion_producer_keeps_exact_master_cold_until_legacy_access(self):
        self._check_axial_producer(
            lambda: bridge.extrude_curve(bridge.make_circle((0, 0, 0), 2), 4, direction=(0, 0, 1)),
            'extrusion', (2,))
        with self.assertRaisesRegex(ValueError, 'the extrusion distance must not be zero'):
            bridge.extrude_curve(bridge.make_circle((0, 0, 0), 2), 0, direction=(0, 0, 1))

    def test_tube_producer_keeps_exact_master_cold_until_legacy_access(self):
        self._check_axial_producer(lambda: bridge.make_tube((0, 0, 0), 1, 2, 4), 'tube', (1, 2))

    def _check_axial_producer(self, make, kind, radii):
        import math
        import rhino3dm as r3
        from narwhal3d import export_commands

        face_count = 2 + len(radii)
        with mock.patch.object(ob, 'shape_from_bytes', side_effect=AssertionError('native shape decode')), \
                mock.patch.object(ob, 'available', side_effect=AssertionError('backend availability queried')):
            proxy = make()
            data, wrapper = kernel.cold_master_brep(proxy)
            self.assertEqual(ob.shape_facts_bytes(data)[:4], (1, 1, 1, face_count))
        self.assertEqual(len(proxy.Faces), face_count)
        self.assertTrue(proxy.IsSolid)
        recipe = kernel.recipe_of(proxy)
        self.assertEqual(recipe['kind'], kind)
        self.assertEqual(wrapper, type(ob.from_recipe(recipe)).__name__)
        model = NarwhalModel()
        history = History(model)
        oid, _ = history.step('Circular extrusion', lambda: model.add_object(proxy, 'Circular extrusion', 0))
        self.assertEqual(history.undo(), 'Circular extrusion')
        self.assertIsNone(model.file.Objects.FindId(oid))
        self.assertIsNone(history.stack.undo(model.snapshot(), restore=model.restore))
        self.assertEqual(history.redo(), 'Circular extrusion')
        restored = model.file.Objects.FindId(oid).Geometry
        self.assertEqual(kernel.cold_master_brep(restored), (data, wrapper))
        with tempfile.TemporaryDirectory() as folder:
            interchange = Path(folder) / 'cylinder.3dm'
            self.assertTrue(model.file.Write(str(interchange), 8))
            exported = r3.File3dm.Read(str(interchange))
            exact = exported.Objects.FindId(oid).Geometry
            self.assertEqual(kernel.recipe_of(exact), recipe)
            self.assertTrue(exact.IsSolid)
            self.assertEqual(len(exact.Faces), face_count)
            measured_radii = []
            for face in exact.Faces:
                if face.IsPlanar(1e-9):
                    continue
                self.assertTrue(face.UnderlyingSurface().ToNurbsSurface().IsRational)
                ud, vd = face.Domain(0), face.Domain(1)
                pt = face.PointAt(ud.T0, vd.T0)
                radius = min(radii, key=lambda r: abs(r - math.hypot(pt.X, pt.Y)))
                measured_radii.append(radius)
                for u in range(11):
                    for v in range(11):
                        pt = face.PointAt(ud.T0 + (ud.T1 - ud.T0) * u / 10,
                                          vd.T0 + (vd.T1 - vd.T0) * v / 10)
                        self.assertAlmostEqual(math.hypot(pt.X, pt.Y), radius, delta=1e-9)
            self.assertEqual(sorted(measured_radii), list(radii))
            step = Path(folder) / 'cylinder.step'
            item = model.file.Objects.FindId(oid)
            with mock.patch.object(ob, 'shape_from_bytes', side_effect=AssertionError('native shape decode')), \
                    mock.patch.object(ob, 'available', side_effect=AssertionError('backend availability queried')):
                export_commands._export_step(model, [item], str(step))
            emitted = step.read_bytes()
            self.assertIn(b'CYLINDRICAL_SURFACE', emitted)
            solid, = ob.import_step(step, 'MM')['solids']
            types = {'CYLINDER': len(radii), 'PLANE': 2}
            volume = 4 * math.pi * (radii[-1]**2 - (radii[0]**2 if len(radii) == 2 else 0))
            self.assertEqual(ob.face_types(solid), types)
            self.assertTrue(ob.is_airtight(solid))
            self.assertAlmostEqual(ob.volume(solid), volume, delta=1e-9)
            self.assertEqual(kernel.recipe_of(item.Geometry), recipe)
            self.assertEqual(kernel.cold_master_brep(item.Geometry), (data, wrapper))
            if kind == 'tube':
                kernel.record_recipe(item.Geometry, dict(recipe, height=5))
                try:
                    with self.assertRaisesRegex(ValueError, 'cold master differs from exact recipe replay'):
                        export_commands._export_step(model, [item], str(step))
                    self.assertEqual(step.read_bytes(), emitted)
                finally:
                    kernel.record_recipe(item.Geometry, recipe)
            target = Path(folder) / 'cylinder.narwhal'
            with mock.patch.object(ob, 'shape_from_bytes', side_effect=AssertionError('native shape decode')):
                self.assertTrue(doc.save_model(model, target))
            self.assertEqual(kernel.cold_master_brep(item.Geometry), (data, wrapper))
            self.assertFalse(model.last_save_warnings)
            if kind == 'tube':
                prepared = doc.prepare_load(target)
                try:
                    prepared.record_by_id[str(oid)]['shape_enum'] = 7
                    with self.assertRaisesRegex(doc.NarwhalDocumentError, 'validated exact master .* changed'):
                        doc.finish_load(prepared, cold_masters=True)
                finally:
                    prepared.cleanup()
            with mock.patch.object(ob, 'shape_from_bytes', side_effect=AssertionError('parent native shape decode')):
                reopened = doc.load_model(target, cold_masters=True)
                self.assertEqual(doc.commit_masters(reopened), 1)
                item = reopened.file.Objects.FindId(oid).Geometry
                self.assertEqual(kernel.cold_master_brep(item), (data, wrapper))
            self.assertIsNone(History(reopened).stack.undo(reopened.snapshot(), restore=reopened.restore))
            self.assertEqual(kernel.recipe_of(item), recipe)
            master = kernel.master_of(item)
            self.assertEqual(ob.face_types(master), types)
            self.assertTrue(ob.is_airtight(master))
            self.assertAlmostEqual(ob.volume(master), volume, delta=1e-9)

    def test_replay_admission_and_mutable_handle(self):
        recipe = {'kind': 'cylinder', 'radius': 2, 'height': 4}
        with mock.patch.object(ob, 'shape_from_bytes', side_effect=AssertionError('native shape decode')):
            data = ob.replay_brep_bytes(recipe)
            proxy = bridge.make_cylinder((0, 0, 0), 2, 4)
            with self.assertRaisesRegex(kernel.KernelError, 'back as a TopoDS_Face'):
                kernel.register_master_bytes(proxy, data, 'TopoDS_Face')
            self.assertIsNone(kernel.master_key_of(proxy))
            with self.assertRaisesRegex(kernel.KernelError, 'immutable B-rep bytes'):
                kernel.register_master_bytes(proxy, bytearray(data))
            kernel.register_master_bytes(proxy, data)
            self.assertEqual(kernel.cold_master_brep(proxy), (data, 'TopoDS_Solid'))
            fingerprint = bridge.subobject_source_fingerprint(proxy, source='master')
            parts = bridge.subobject_parts(proxy)
            self.assertTrue(bridge.geometry_is_valid(proxy))
            with mock.patch.object(ob, 'shape_facts_bytes', side_effect=kernel.KernelError('native shape facts unavailable')):
                self.assertFalse(bridge.geometry_is_valid(proxy))
            face = bridge.extract_subobject(proxy, 'face', 1)
            extracted = kernel.cold_master_brep(face)
            self.assertEqual((len(face.Faces), extracted[1]), (1, 'TopoDS_Face'))
            self.assertEqual(kernel.recipe_of(face), {"kind": "face", "index": 1, "a": kernel.recipe_of(proxy)})
            self.assertEqual(kernel.cold_master_brep(proxy), (data, "TopoDS_Solid"))
            with self.assertRaisesRegex(bridge.SubObjectError, 'face index 4 out of range'):
                bridge.extract_subobject(proxy, 'face', 4)
            wire, source = bridge.extract_wireframe(proxy)
            self.assertEqual((len(wire), source), (3, 'master'))
            curves = [bridge.curve_recipe(c) for c, _, _ in bridge.object_snap_sources(proxy)]
            self.assertEqual(curves, [bridge.curve_recipe(c) for c in wire])
            self.assertEqual(len(bridge.geometry_snap_targets(proxy)), 3)
            self.assertEqual(parts['source'], 'master')
            self.assertEqual(len(parts['faces']), 3)
            self.assertIsNotNone(fingerprint)
            self.assertEqual(bridge.subobject_source_fingerprint(proxy, source='master'), fingerprint)
        shape = kernel.master_of(proxy)
        self.assertEqual(extracted[0], ob.shape_to_bytes(ob.face_at(shape, 1), triangles=False))
        warm = bridge.subobject_source_fingerprint(proxy, source='master')
        self.assertNotEqual(warm, fingerprint)
        self.assertEqual(bridge.subobject_parts(proxy), parts)
        self.assertEqual(curves, [bridge.curve_recipe(c) for c, _, _ in bridge.object_snap_sources(proxy)])
        shape.Move(ob.NativePlacement((1, 0, 0, 10, 0, 1, 0, 0, 0, 0, 1, 0)))
        self.assertIs(kernel.master_of(proxy), shape)
        self.assertGreater(x_range(shape)[0], 7)
        self.assertNotEqual(bridge.subobject_source_fingerprint(proxy, source='master'), warm)
        self.assertEqual(min(p[0] for _, p in bridge.subobject_parts(proxy)['vertices']), 12)
        self.assertIsNone(kernel.cold_master_brep(proxy))

    def test_native_warm_value_codec_and_in_place_location(self):
        from OCP.gp import gp_Trsf, gp_Vec
        from OCP.TopLoc import TopLoc_Location
        from OCP.BinTools import BinTools, BinTools_FormatVersion
        from OCP.TopAbs import TopAbs_FACE
        from OCP.TopExp import TopExp
        from OCP.collections import IndexedMap_TopoDS_Shape_TopTools_ShapeMapHasher as ShapeMap
        from OCP.TopoDS import TopoDS, TopoDS_Shape
        from io import BytesIO

        def encode_legacy(shape, triangles=True, *, format_version=None):
            out = BytesIO()
            if triangles and format_version is None:
                BinTools.Write_s(shape, out)
            else:
                version = (BinTools_FormatVersion.BinTools_FormatVersion_CURRENT
                           if format_version is None else BinTools_FormatVersion(format_version))
                BinTools.Write_s(shape, out, triangles, False, version)
            return out.getvalue()

        recipe = {'kind': 'cylinder', 'radius': 2, 'height': 4}
        data = ob.replay_brep_bytes(recipe)
        legacy = TopoDS_Shape()
        BinTools.Read_s(legacy, BytesIO(data))
        legacy = TopoDS.Solid(legacy)
        indexed = ShapeMap()
        TopExp.MapShapes_s(legacy, TopAbs_FACE, indexed)
        proxy = bridge.make_cylinder((0, 0, 0), 2, 4)
        kernel.register_master_bytes(proxy, data, 'TopoDS_Solid')
        shape = kernel.master_of(proxy)
        self.assertIs(kernel.master_of(proxy), shape)
        self.assertIsNone(kernel.cold_master_brep(proxy))
        self.assertEqual(shape.ShapeType().name, legacy.ShapeType().name)
        self.assertEqual(ob.face_bytes_at(data, 1), encode_legacy(indexed.FindKey(1), False))
        with self.assertRaisesRegex(kernel.KernelError, 'exact BinTools bytes'):
            ob.shape_to_bytes(legacy)
        with self.assertRaisesRegex(kernel.KernelError, 'exact BinTools bytes'):
            kernel.register_master(proxy.Duplicate(), legacy)
        with self.assertRaisesRegex(kernel.KernelError, 'back as a TopoDS_Face'):
            ob.shape_from_bytes(data, 'TopoDS_Face')
        self.assertRegex(ob.document_kernel_binding()[0], r'^\d+\.\d+\.\d+')
        for version in (None, 1, 2, 3, 4):
            for triangles in (False, True):
                self.assertEqual(ob.shape_to_bytes(shape, triangles, format_version=version),
                                 encode_legacy(legacy, triangles, format_version=version))
        other = proxy.Duplicate()
        kernel.register_master(other, shape)
        self.assertIs(kernel.master_of(other), shape)
        self.assertEqual(kernel.master_store_entry(other)['sha256'],
                         hashlib.sha256(encode_legacy(legacy)).hexdigest())
        trsf = gp_Trsf()
        trsf.SetTranslation(gp_Vec(10, 0, 0))
        placement = ob.NativePlacement((1, 0, 0, 10, 0, 1, 0, 0, 0, 0, 1, 0))
        fingerprint = bridge.subobject_source_fingerprint(proxy, source='master')
        with self.assertRaisesRegex(kernel.KernelError, "native rigid placement"):
            shape.Move(TopLoc_Location(trsf))
        self.assertEqual(bridge.subobject_source_fingerprint(proxy, source='master'), fingerprint)
        shape.Move(placement)
        legacy.Move(TopLoc_Location(trsf))
        self.assertNotEqual(bridge.subobject_source_fingerprint(proxy, source='master'), fingerprint)
        self.assertEqual(min(p[0] for _, p in bridge.subobject_parts(proxy)['vertices']), 12)
        self.assertEqual(ob.shape_to_bytes(shape), encode_legacy(legacy))
        shape.Location(placement)
        legacy.Location(TopLoc_Location(trsf))
        self.assertEqual(ob.shape_to_bytes(shape), encode_legacy(legacy))
        shape.Reverse()
        legacy.Reverse()
        self.assertEqual(shape.Orientation(), int(legacy.Orientation()))
        self.assertEqual(ob.shape_to_bytes(shape), encode_legacy(legacy))
        self.assertIs(kernel.master_of(proxy), shape)

    def test_native_recipe_and_operation_decoders(self):
        recipe = {'kind': 'cylinder', 'radius': 2, 'height': 4}
        shape = ob.from_recipe(recipe)
        self.assertEqual(type(shape).__name__, 'TopoDS_Solid')
        self.assertIs(ob._downcast(shape), shape)
        face = ob.face_at(shape, 1)
        self.assertEqual(face.ShapeType().name, 'TopAbs_FACE')
        matrix = (1, 0, 0, 10, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
        moved = ob.transform(shape, matrix)
        self.assertEqual(ob.tight_bbox(moved)[0][0], 8)
        proxy = bridge.make_cylinder((0, 0, 0), 2, 4)
        kernel.register_master_bytes(proxy, ob.replay_brep_bytes(recipe), 'TopoDS_Solid')
        warm = kernel.master_of(proxy)
        token = bridge.subobject_source_fingerprint(proxy, source='master')
        warm.Move(ob.NativePlacement(matrix[:12]))
        self.assertIs(kernel.master_of(proxy), warm)
        self.assertIsNone(kernel.cold_master_brep(proxy))
        self.assertNotEqual(bridge.subobject_source_fingerprint(proxy, source='master'), token)
        self.assertEqual(min(p[0] for _, p in bridge.subobject_parts(proxy)['vertices']), 12)
        self.assertEqual(type(ob._downcast(ob.compound([shape, moved]))).__name__, 'TopoDS_Compound')
        for version in range(1, 5):
            wire = ob.shape_to_bytes(shape, False, format_version=version)
            self.assertEqual(ob.shape_to_bytes(ob.shape_from_bytes(wire), False, format_version=version), wire)
        with self.assertRaisesRegex(kernel.KernelError, 'back as a TopoDS_Face'):
            ob.shape_from_bytes(wire, 'TopoDS_Face')
        with mock.patch('narwhal3d.native_geometry._load_locked', return_value=None):
            self.assertFalse(ob.available())
            with self.assertRaisesRegex(kernel.KernelError, 'native exact shape runtime unavailable'):
                ob.from_recipe(recipe)
            with self.assertRaisesRegex(ValueError, 'Torus: native exact shape runtime unavailable'):
                bridge.make_torus((0, 0, 0), 3, 1)

    def test_historical_bytes_one_undo_and_document_reload(self):
        proxy = drilled_box()
        recipe = kernel.recipe_of(proxy)
        shape = kernel.master_of(proxy)
        wrapper = type(shape).__name__
        for version in (1, 2, 3, 4):
            with self.subTest(version=version):
                wire = ob.shape_to_bytes(shape, triangles=False, format_version=version)
                self.assertEqual(ob.document_master_bytes(wire, version), ob.shape_to_bytes(
                    ob.shape_from_bytes(wire, wrapper), triangles=False, format_version=version))
                trial = proxy.Duplicate()
                kernel.register_master_bytes(trial, wire, wrapper)
                self.assertEqual(kernel.cold_master_brep(trial), (wire, wrapper))
        wire = ob.replay_brep_bytes(recipe)
        key = kernel.register_master_bytes(proxy, wire, wrapper)
        model = NarwhalModel()
        history = History(model)
        oid, _ = history.step('Add immutable master', lambda: model.add_object(proxy, 'Drilled', 0))
        self.assertEqual(history.undo(), 'Add immutable master')
        self.assertIsNone(model.file.Objects.FindId(oid))
        self.assertIsNone(history.stack.undo(model.snapshot(), restore=model.restore))
        self.assertEqual(history.redo(), 'Add immutable master')
        item = model.file.Objects.FindId(oid)
        self.assertEqual(kernel.master_key_of(item.Geometry), key)
        self.assertEqual(kernel.master_store_entry(item.Geometry)['sha256'], hashlib.sha256(wire).hexdigest())
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'immutable-master.narwhal'
            self.assertTrue(doc.save_model(model, target))
            self.assertFalse(model.last_save_warnings, model.last_save_warnings)
            reopened = doc.load_model(target)
            self.assertEqual(doc.commit_masters(reopened), 1)
            item = reopened.file.Objects.FindId(oid)
            self.assertIsNotNone(item)
            self.assertEqual(kernel.recipe_of(item.Geometry), recipe)
            self.assertEqual(summary(kernel.master_of(item.Geometry)), summary(shape))


class NativeMasterStoreTests(unittest.TestCase):
    def setUp(self):
        self.geometry = drilled_box()
        self.key = kernel.master_key_of(self.geometry)
        self.master = kernel.master_of(self.geometry)
        self.expected = summary(self.master)

    def test_register_publishes_exact_bytes_and_recipe_natively(self):
        self.assertEqual(self.expected[1], {'PLANE': 6, 'CYLINDER': 1})
        self.assertTrue(self.expected[2])
        entry = kernel.master_store_entry(self.geometry)
        self.assertEqual(entry['key'], self.key)
        self.assertEqual(entry['sha256'],
                         hashlib.sha256(bytes(ob.shape_to_bytes(self.master))).hexdigest())
        self.assertEqual(entry['recipe'], kernel.recipe_of(self.geometry))
        self.assertEqual(entry['recipe']['kind'], 'boolean')

    def test_python_registry_is_deleted(self):
        for name in ('_MASTERS', '_MASTER_GEN'):
            self.assertFalse(hasattr(kernel, name), f'kernel.{name} must not exist')
        generation = kernel.master_store().info(self.key)[0]
        self.assertTrue(generation)
        self.assertTrue(all(isinstance(k, tuple) and len(k) == 2 for k in kernel._DECODED),
                        'the decode cache is keyed by exact handle (key, generation)')
        self.assertIs(kernel._DECODED[(self.key, generation)], self.master)

    def test_native_store_not_python_cache_is_the_authority(self):
        generation = kernel.master_store().info(self.key)[0]
        # A cache miss decodes the exact native bytes ...
        kernel._DECODED.pop((self.key, generation))
        decoded = kernel.master_of(self.geometry)
        self.assertIsNot(decoded, self.master)
        self.assertEqual(summary(decoded), self.expected)
        # ... and a cached shape the store no longer holds is NOT a master.
        kernel.master_store().drop(self.key)
        self.assertIn((self.key, generation), kernel._DECODED)
        self.assertIsNone(kernel.master_of(self.geometry))
        self.assertIn('NO master is registered', kernel.honesty_problem(self.geometry) or '')

    def test_opaque_test_values_are_native_handles_never_exact(self):
        proxy = bridge.make_box((0, 0, 0), (1, 1, 0), 1)
        sentinel = object()
        key = kernel.register_master(proxy, sentinel)
        self.assertIs(kernel.master_of(proxy), sentinel)
        self.assertFalse(kernel.master_store_entry(proxy)['exact'])
        # The value lives only under its native handle: once the store drops the
        # handle, nothing answers for it, and a reinstated entry cannot be decoded.
        with kernel.master_rollback() as scope:
            kernel._evict(key)
            self.assertIsNone(kernel.master_of(proxy))
            scope.restore([key])
            self.assertIsNone(kernel.master_of(proxy), 'an opaque value is never decoded')

    def test_object_identity_add_copy_delete_undo_redo(self):
        model = published()
        history = History(model)
        oid, copy_id = history.step('Add', lambda: (
            model.add_object(self.geometry, 'Drilled', 0)[0],                  # add hook
            model.add_object(self.geometry.Duplicate(), 'Copy', 0)[0]))
        self.assertEqual(kernel.object_master_handle(oid),
                         (self.key, kernel.master_store().info(self.key)[0]))
        # A copy (Duplicate keeps the user strings) binds the same immutable handle ...
        self.assertEqual(kernel.object_master_handle(copy_id)[0], self.key)
        # ... and stays independent: moving the copy rebinds ONLY the copy.
        self.assertTrue(history.step('Move', lambda: model.replace_geometry(
            copy_id, bridge.transform_geometry(model.file.Objects.FindId(copy_id).Geometry,
                                               bridge.r3.Transform.Translation(50, 0, 0)))))
        self.assertNotEqual(kernel.object_master_handle(copy_id)[0], self.key)
        original = kernel.object_master(oid)
        self.assertEqual(summary(original), self.expected)
        self.assertLess(x_range(original)[1], 11, 'the source did not move')
        self.assertGreater(x_range(kernel.object_master(copy_id))[0], 49)
        # A key a live object is bound to is never collected from under it.
        self.assertFalse(kernel.master_store().drop(self.key))
        self.assertIs(kernel.object_master(oid), original)
        # Delete both: unbound at once, and the original's master collected everywhere.
        self.assertEqual(history.step('Delete', lambda: [
            model.remove_object(item) for item in (oid, copy_id)]), [True, True])
        for item in (oid, copy_id):
            self.assertIsNone(kernel.object_master_handle(item))             # delete hook
        kernel._evict(self.key)
        self.assertEqual(kernel.master_store().info(self.key)[0], 0)
        self.assertIsNone(kernel.object_master(oid))

        self.assertEqual([history.undo(), history.undo()], ['Delete', 'Move'])
        self.assertEqual(kernel.object_master_handle(oid)[0], self.key)
        self.assertEqual(kernel.object_master_handle(copy_id)[0], self.key)
        self.assertEqual(summary(kernel.object_master(copy_id)), self.expected)
        self.assertEqual([history.redo(), history.redo()], ['Move', 'Delete'])
        self.assertIsNone(kernel.object_master_handle(oid))
        self.assertEqual([history.undo(), history.undo(), history.undo()],
                         ['Delete', 'Move', 'Add'])                       # Undo past add
        self.assertIsNone(kernel.object_master_handle(oid))
        self.assertIsNone(kernel.object_master_handle(copy_id))

    def test_object_identity_survives_save_reload(self):
        model = published()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'bound.narwhal'
            self.assertTrue(doc.save_model(model, target))
            kernel.forget_masters()                     # a new process: nothing survives
            self.assertEqual(kernel.master_store().stats()['objects'], 0)
            reopened = doc.load_model(target)
            doc.commit_model(state.app_state, reopened, str(target))   # reload hook
            self.assertEqual(summary(kernel.object_master(oid)), self.expected)
            self.assertIsNone(kernel.object_master(uuid.uuid4()))

    def test_undo_redo_save_reload_step_restores_from_native_records(self):
        # NOT the published document: it owns no object bindings, so its Undo/Redo
        # rests on the record's native entry capture alone.
        model = NarwhalModel()
        history = History(model)
        oid, _ = history.step('Add', lambda: model.add_object(self.geometry, 'Drilled', 0))
        self.assertTrue(history.step('Delete', lambda: model.remove_object(oid)))
        # The collector reclaims the master everywhere: cache and live native entry.
        kernel._evict(self.key)
        self.assertFalse(any(k == self.key for k, _ in kernel._DECODED))
        self.assertEqual(kernel.master_store().info(self.key)[0], 0)

        self.assertEqual(history.undo(), 'Delete')
        proxy = model.file.Objects.FindId(oid).Geometry
        restored = kernel.master_of(proxy)
        self.assertIsNotNone(restored, 'Undo lost the exact master')
        self.assertEqual(summary(restored), self.expected)
        self.assertIsNone(kernel.honesty_problem(proxy))
        self.assertEqual(history.redo(), 'Delete')
        self.assertIsNone(model.file.Objects.FindId(oid))
        kernel._evict(self.key)
        self.assertEqual(history.undo(), 'Delete')                    # Undo again
        proxy = model.file.Objects.FindId(oid).Geometry
        self.assertEqual(summary(kernel.master_of(proxy)), self.expected)

        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'drilled.narwhal'
            self.assertTrue(doc.save_model(model, target))
            kernel.forget_masters()                     # a new process: nothing survives
            self.assertEqual(kernel.master_store().stats()['entries'], 0)
            reopened = doc.load_model(target)
            doc.commit_masters(reopened)
            item = reopened.file.Objects.FindId(oid).Geometry
            master = kernel.master_of(item)
            self.assertEqual(summary(master), self.expected)
            self.assertIsNotNone(kernel.master_store_entry(item))
            step = Path(folder) / 'drilled.step'
            ob.export_step(master, str(step))
            self.assertIn('CYLINDRICAL_SURFACE', step.read_text(errors='replace'))


class _Shown:
    def __init__(self, name):
        self.name = name


class HeadlessContext(commands.NarwhalContext):
    """The production command context (its Undo/Redo, note_change and publication
    paths) with only the Blender display and the clipboard replaced."""

    def __init__(self, model):
        super().__init__(model)
        self.selection, self.clipboard, self.made = [], None, 0

    def selected_objects(self):
        return [_Shown(name) for name in self.selection]

    def select_by_names(self, names, already_expanded=False):
        self.selection = list(names)
        return list(names)

    def object_by_name(self, name):
        return None

    def rebuild_display(self):
        return 0

    def active_cplane(self):
        return None

    def add_geometry(self, geom, base_name, layer_index=None, *, publication_check=None,
                     attributes=None):
        self.made += 1
        name = f'{base_name}_{self.made}'
        oid, _ = self.model.add_object(geom, name, int(layer_index or 0),
                                       attributes=attributes)
        return oid, name

    def set_clipboard_text(self, text):
        self.clipboard = text

    def get_clipboard_text(self):
        return self.clipboard


def run_command(ctx, key, lines=()):
    command = type(commands.COMMANDS[key])()
    reply = command.begin(ctx)
    for line in lines:
        reply = command.feed(line, ctx)
    return reply


class NativeExtrudePublicationTests(unittest.TestCase):
    """Actual document/history/kernel APIs; only display and deliberate faults are replaced.

    Python is required here to exercise the Blender-facing command/context integration.
    The session, registry, exact-master bindings and Undo history are the real native ones.
    """

    def test_first_effect_after_edits_and_every_publication_exit(self):
        for fault in (None, "kernel", "snapshot", "rows", "add", "resolve"):
            for nested in (False, True):
                with self.subTest(fault=fault, nested=nested):
                    model = published()
                    ctx = HeadlessContext(model)
                    model.before_change = lambda: ctx.undo.recording and ctx.note_change()
                    ctx.begin_undo("Earlier")
                    oid, _ = model.add_object(drilled_box(), "Part", 0)
                    ctx.end_undo()
                    # Change the current exact binding beyond the earlier record's capture.
                    model.replace_geometry(oid, bridge.make_box((20, 0, 0), (23, 4, 0), 5))
                    model.add_object(bridge.make_circle((0, 0, 0), 3), "Prof", 0)
                    expected = kernel.object_master_handle(oid)
                    entry = kernel.master_store_entry(model.file.Objects.FindId(oid).Geometry)
                    before_ids = {str(o.Attributes.Id) for o in model.file.Objects}
                    before_undo = ctx.undo.undo_names()
                    store = kernel.master_store()
                    open_before = store.open_rollbacks()
                    cmd = type(commands.COMMANDS["extrudecrv"])()
                    cmd.begin(ctx)
                    for line in ("Prof", "DeleteInput=Yes"):
                        cmd.feed(line, ctx)
                    if nested:
                        ctx.begin_undo("Outer")
                        ctx.note_change()
                    real_add = ctx.add_geometry
                    made = []

                    def add_then_fail(*args, **kwargs):
                        result = real_add(*args, **kwargs)
                        made.append(str(result[0]))
                        raise RuntimeError("publication fault")

                    if fault == "kernel":
                        injection = mock.patch.object(bridge, "extrude_curve", side_effect=ValueError("kernel refusal"))
                    elif fault == "add":
                        injection = mock.patch.object(ctx, "add_geometry", side_effect=add_then_fail)
                    elif fault == "snapshot":
                        injection = mock.patch.object(model, "snapshot", side_effect=RuntimeError("publication fault"))
                    elif fault in ("rows", "resolve"):
                        method = "effect_points" if fault == "rows" else "resolve"
                        injection = mock.patch.object(commands.native_command.Session, method,
                                                      side_effect=RuntimeError("publication fault"))
                    else:
                        injection = mock.patch.object(ctx, "add_geometry", wraps=real_add)
                    with injection:
                        if fault in ("snapshot", "rows", "add", "resolve"):
                            with self.assertRaises(Exception) as caught:
                                cmd.feed("5", ctx)
                            self.assertIsInstance(caught.exception, RuntimeError)
                            self.assertEqual(str(caught.exception), "publication fault")
                        else:
                            try:
                                message, done = cmd.feed("5", ctx)
                            except Exception as exc:
                                self.fail(f"first effect after edits failed: {exc}")
                            self.assertTrue(done, message)
                            if fault == "kernel":
                                self.assertIn("kernel refusal", message)
                    self.assertEqual(store.open_rollbacks(), open_before, "rollback scope leaked")
                    self.assertIsNone(cmd._native, "native session leaked")
                    self.assertEqual(ctx.undo.recording, nested)
                    if nested:
                        self.assertTrue(ctx.undo.captured, "outer capture was discarded")
                    self.assertEqual(kernel.object_master_handle(oid), expected)
                    self.assertEqual(kernel.master_store_entry(model.file.Objects.FindId(oid).Geometry), entry)
                    if fault:
                        self.assertEqual({str(o.Attributes.Id) for o in model.file.Objects}, before_ids)
                        self.assertEqual(ctx.undo.undo_names(), before_undo, "failed publication added an Undo")
                        if nested:
                            ctx.undo.abandon()
                        for created in made:
                            self.assertIsNone(kernel.object_master_handle(created), "failed solid stayed bound")
                    else:
                        if nested:
                            ctx.end_undo()
                        self.assertEqual(ctx.undo.undo_names(), ["Outer" if nested else "ExtrudeCrv"] + before_undo)
                        solid = next(o for o in model.file.Objects if o.Attributes.Name.startswith("Extrusion_"))
                        self.assertEqual(summary(kernel.object_master(str(solid.Attributes.Id)))[1],
                                         {"PLANE": 2, "CYLINDER": 1})
                        self.assertAlmostEqual(ob.volume(kernel.master_of(solid.Geometry)), 45 * 3.141592653589793)
                        self.assertTrue(ctx.undo_last())
                        self.assertEqual({str(o.Attributes.Id) for o in model.file.Objects}, before_ids)
                        self.assertEqual(kernel.object_master_handle(oid), expected)
                        self.assertTrue(ctx.redo_last())
                        self.assertEqual(model.object_count(), 2)


class ProductionBindingTests(unittest.TestCase):
    """Every binding comes from a production path; these tests only LOOK."""

    def ids(self, model):
        return {(o.Attributes.Name or ''): str(o.Attributes.Id) for o in model.file.Objects}

    def assert_exact(self, model, seen, step):
        """Each object is bound to exactly the live master its geometry names (or to
        nothing when it names none); an id no longer in the document is unbound."""
        store = kernel.master_store()
        present = set()
        for fobj in model.file.Objects:
            oid, geom = str(fobj.Attributes.Id), fobj.Geometry
            present.add(oid)
            key = kernel.master_key_of(geom)
            generation = store.info(key)[0] if key else 0
            expected = (key, generation) if generation else None
            self.assertEqual(kernel.object_master_handle(oid), expected,
                             f'{step}: {fobj.Attributes.Name} bound to the wrong handle')
            if expected is not None:
                self.assertIs(kernel.object_master(oid), kernel.master_of(geom), step)
        for oid in set(seen) - present:
            self.assertIsNone(kernel.object_master_handle(oid), f'{step}: {oid} still bound')
        seen.update(present)

    def test_commands_undo_redo_bind_exactly(self):
        model = published()
        ctx = HeadlessContext(model)
        seen = set()
        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        message, _ = boolean._recorded(ctx, lambda: boolean.execute(ctx))
        self.assertIn('Created Boolean_', message)
        names = self.ids(model)
        result_name = next(n for n in names if n.startswith('Boolean_'))
        result = names[result_name]
        self.assertIsNotNone(kernel.object_master_handle(result), 'boolean add hook')
        self.assertEqual(summary(kernel.object_master(result))[1],
                         {'PLANE': 6, 'CYLINDER': 1})
        self.assert_exact(model, seen, 'BooleanDifference')

        # Rotate edits the document geometry IN PLACE (a fresh master key); the next
        # record boundary -- Paste's snapshot -- rebinds it before capturing.
        ctx.selection = [result_name]
        before = kernel.object_master_handle(result)
        run_command(ctx, 'rotate', ['0,0,0', '90'])
        self.assertNotEqual(
            kernel.master_key_of(model.file.Objects.FindId(result).Geometry), before[0])
        commands.CopyToClipboardCmd().execute(ctx)
        paste = commands.PasteCmd()
        paste.execute(ctx)
        pasted = self.ids(model)[paste.pasted_names[0]]
        self.assertNotEqual(kernel.object_master_handle(pasted)[0],
                            kernel.object_master_handle(result)[0],
                            'a pasted solid owns its own rehydrated master')
        self.assertEqual(summary(kernel.object_master(pasted)),
                         summary(kernel.object_master(result)))
        self.assert_exact(model, seen, 'Rotate + Paste')

        # Cut removes the pasted copy at once (delete hook); the source keeps its master.
        ctx.selection = list(paste.pasted_names)
        commands.CutCmd().execute(ctx)
        self.assertIsNone(kernel.object_master_handle(pasted), 'cut delete hook')
        self.assert_exact(model, seen, 'Cut')

        self.assertEqual(ctx.undo.undo_names()[:4],
                         ['Cut', 'Paste', 'Rotate', 'BooleanDifference'])
        for step in ('Cut', 'Paste', 'Rotate', 'BooleanDifference'):
            self.assertEqual(ctx.undo_last(), step)
            self.assert_exact(model, seen, f'Undo {step}')
        self.assertIsNone(kernel.object_master_handle(result))
        for step in ('BooleanDifference', 'Rotate', 'Paste', 'Cut'):
            self.assertEqual(ctx.redo_last(), step)
            self.assert_exact(model, seen, f'Redo {step}')
        self.assertIsNotNone(kernel.object_master_handle(result))

    def test_history_owns_exact_master_captures_box_cylinder_move(self):
        """A1 slice: application_core HISTORY owns each record's exact master capture.

        Box + cylinder creation, then Move (fresh exact masters), then Undo/Redo: every
        record payload's capture is taken and owned by the native history
        (`payload_masters`), its only route is that payload, and each object returns to the
        byte-identical exact
        master (SHA256 of the OCCT bytes) it had in that state. Clearing the history
        releases the captures natively.
        """
        model = published()
        ctx = HeadlessContext(model)
        store = kernel.master_store()

        def exact():
            out = {}
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is None:
                    continue
                out[fobj.Attributes.Name] = (entry['sha256'],
                                             summary(kernel.master_of(fobj.Geometry)))
            return out

        def owned_by_history():
            stack = ctx.undo._backend
            values = [v for v in stack._arena.values() if getattr(v, 'masters', None)]
            self.assertTrue(values, 'no record carries a master capture')
            for value in values:
                self.assertIsNotNone(stack.payload_masters(value),
                                     'the history does not own this record\'s capture')
                self.assertEqual(value.masters._payload, stack._identity[id(value)],
                                 'the record\'s master route is not its own payload')

        # box + cylinder creation, then BooleanDifference (the master-backed producer:
        # 7 faces {PLANE:6, CYLINDER:1}), then Move -- each one Undo record.
        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        boolean._recorded(ctx, lambda: boolean.execute(ctx))
        name = next(n for n in self.ids(model) if n.startswith('Boolean_'))
        created = exact()
        self.assertEqual(created[name][1][1], {'PLANE': 6, 'CYLINDER': 1})
        self.assertTrue(created[name][1][2], 'not airtight')
        ctx.selection = [name]
        run_command(ctx, 'move', ['0,0,0', '25,0,0'])
        moved = exact()
        self.assertNotEqual(moved[name][0], created[name][0], 'the solid did not move')
        self.assertEqual(moved[name][1], created[name][1], 'Move changed the shape')
        before = store.stats()['snapshots']
        self.assertEqual(ctx.undo_last(), 'Move')
        owned_by_history()
        self.assertEqual(exact(), created, 'Undo did not restore the exact masters')
        self.assertEqual(ctx.redo_last(), 'Move')
        self.assertEqual(exact(), moved, 'Redo did not restore the exact masters')
        self.assertEqual(ctx.undo_last(), 'Move')
        self.assertEqual(exact(), created)
        owned_by_history()
        self.assertGreaterEqual(store.stats()['snapshots'], before)
        ctx.undo.clear()
        gc.collect()
        self.assertLess(store.stats()['snapshots'], before,
                        'retired history payloads did not release their captures')

    def _sha_chain(self):
        """Box + cylinder -> BooleanDifference -> Move -> FilletEdge, then Undo x3 and
        Redo x3. Returns, per visited state, the sorted SHA256 of every object's exact
        master bytes with its (volume, face types, airtight)."""
        from narwhal3d.native_history import NativeUndoStack
        model = published()
        ctx = HeadlessContext(model)

        def state_of():
            out = []
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is not None:
                    out.append((entry['sha256'], repr(summary(kernel.master_of(fobj.Geometry)))))
            return tuple(sorted(out))

        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        states = [state_of()]
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        boolean._recorded(ctx, lambda: boolean.execute(ctx))
        name = next(n for n in self.ids(model) if n.startswith('Boolean_'))
        states.append(state_of())
        ctx.selection = [name]
        run_command(ctx, 'move', ['0,0,0', '25,0,0'])
        states.append(state_of())
        oid = self.ids(model)[name]
        fillet = type(commands.COMMANDS['filletedge'])()

        def apply_fillet():
            geom = model.file.Objects.FindId(oid).Geometry
            filleted = bridge.bevel_edges_occt(geom, 0.5, edge_indices=[1])
            self.assertIsNotNone(filleted, bridge.last_occt_decline())
            ctx.note_change(fillet.name)
            model.replace_geometry(oid, filleted)
        fillet._recorded(ctx, apply_fillet)
        states.append(state_of())
        filleted = summary(kernel.object_master(oid))
        self.assertIn('CYLINDER', filleted[1])
        self.assertTrue(filleted[2], 'fillet not airtight')
        self.assertEqual(len(set(states)), 4, 'every step must change the exact masters')
        visited = []
        for _ in range(3):
            ctx.undo_last()
            visited.append(state_of())
        for _ in range(3):
            ctx.redo_last()
            visited.append(state_of())
        self.assertEqual(visited, states[2::-1] + states[1:],
                         'Undo/Redo did not return each state\'s exact masters')
        self.assertIsInstance(ctx.undo._backend, NativeUndoStack)
        return states + visited

    def test_history_drives_restore_byte_identical_per_state(self):
        """A1 steps 1+2 and slice 3b: Undo/Redo restore is driven by the history
        (`restore_masters` for keys, the capture-owned binding delta for objects, never a
        host object list) from captures the history took itself, and every state
        visited by Undo x3 / Redo x3 is byte-identical (SHA256) to the state it names."""
        from narwhal3d.native_history import NativeUndoStack
        calls, deltas = [], []
        native, delta = NativeUndoStack.restore_masters, NativeUndoStack.restore_bindings

        def counted(stack, payload, keys, objects):
            calls.append((len(keys), len(objects)))
            return native(stack, payload, keys, objects)

        def counted_delta(stack, payload):
            deltas.append(payload)
            return delta(stack, payload)
        NativeUndoStack.restore_masters = counted
        NativeUndoStack.restore_bindings = counted_delta
        try:
            routed = self._sha_chain()
        finally:
            NativeUndoStack.restore_masters, NativeUndoStack.restore_bindings = native, delta
        self.assertTrue(any(k for k, _ in calls) and not any(o for _, o in calls),
                        f'Undo/Redo keys not restored natively, or a host object list: {calls}')
        self.assertGreaterEqual(len(deltas), 6, 'Undo/Redo bindings bypassed the native delta')
        self.assertEqual(len(routed), 10)

    def test_native_bindings_sha256_identical_across_full_edit_chain(self):
        """A1 step 4 proof. Box + Cylinder -> BooleanDifference -> Move -> FilletEdge ->
        Copy -> Delete (the native adapter's route: original delete, registry mark, the
        published membership that unbinds natively, then the projection) -> Paste, then
        Undo x6 and Redo x6. Every visited state has byte-identical (SHA256) exact masters
        to the state it names, and every object is bound to exactly its own master."""
        model = published()
        ctx = HeadlessContext(model)
        seen = set()

        def state_of(step):
            # An in-place edit (Move) rebinds at the next record boundary, by design.
            model.snapshot()
            self.assert_exact(model, seen, step)
            out = []
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is not None:
                    out.append((entry['sha256'], repr(summary(kernel.master_of(fobj.Geometry)))))
            return tuple(sorted(out))

        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        states = [state_of('Box + Cylinder')]
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        boolean._recorded(ctx, lambda: boolean.execute(ctx))
        name = next(n for n in self.ids(model) if n.startswith('Boolean_'))
        oid = self.ids(model)[name]
        states.append(state_of('BooleanDifference'))
        ctx.selection = [name]
        run_command(ctx, 'move', ['0,0,0', '25,0,0'])
        states.append(state_of('Move'))
        fillet = type(commands.COMMANDS['filletedge'])()

        def apply_fillet():
            filleted = bridge.bevel_edges_occt(model.file.Objects.FindId(oid).Geometry, 0.5,
                                               edge_indices=[1])
            self.assertIsNotNone(filleted, bridge.last_occt_decline())
            ctx.note_change(fillet.name)
            model.replace_geometry(oid, filleted)
        fillet._recorded(ctx, apply_fillet)
        states.append(state_of('FilletEdge'))
        before = set(self.ids(model).values())
        ctx.selection = [name]
        # HeadlessContext.add_geometry skips the production note_change; take it here,
        # before the document changes, as NarwhalContext.add_geometry does.
        ctx.begin_undo('Copy')
        ctx.note_change('Copy')
        run_command(ctx, 'copy', ['0,0,0', '0,40,0', ''])
        ctx.end_undo()
        copied = sorted(set(self.ids(model).values()) - before)
        self.assertEqual(len(copied), 1, 'Copy made no copy')
        self.assertIsNotNone(kernel.object_master_handle(copied[0]))
        states.append(state_of('Copy'))
        delete = type(commands.COMMANDS['delete'])()

        def native_delete():
            ctx.note_change(delete.name)
            model_module.SDK_ORIGINALS['delete'](model.file.Objects, copied[0])
            model._object_registry.mark([copied[0]], moved=True)
            model._object_registry.sync()          # the adapter's publication
            self.assertIsNone(kernel.object_master_handle(copied[0]),
                              'the native publication did not unbind the deleted copy')
            model_module.note_native_edit([copied[0]], moved=True)
        delete._recorded(ctx, native_delete)
        states.append(state_of('Delete'))
        ctx.selection = [name]
        commands.CopyToClipboardCmd().execute(ctx)
        paste = commands.PasteCmd()
        paste.execute(ctx)
        self.assertEqual(len(paste.pasted_names), 1)
        states.append(state_of('Paste'))
        # Deleting the copy returns exactly the FilletEdge masters; every other step
        # changes them.
        self.assertEqual(states[5], states[3], 'Delete did not leave the exact masters')
        self.assertEqual(len(set(states)), len(states) - 1, 'a step left the masters alone')
        self.assertEqual(ctx.undo.undo_names()[:6],
                         ['Paste', 'Delete', 'Copy', 'FilletEdge', 'Move', 'BooleanDifference'])
        visited = []
        for step in range(6):
            ctx.undo_last()
            visited.append(state_of(f'Undo {step}'))
        self.assertEqual(visited, states[-2::-1], 'Undo did not return each exact state')
        visited = []
        for step in range(6):
            ctx.redo_last()
            visited.append(state_of(f'Redo {step}'))
        self.assertEqual(visited, states[1:], 'Redo did not return each exact state')

    def _rollback_chain(self):
        """Box + cylinder -> BooleanDifference -> FilletEdge -> Move, then a command that
        replaces the solid, deletes the live exact master and FAILS: its rollback must
        return every exact master to the pre-command state. Returns the SHA256 state
        per step (and after the rollback)."""
        model = published()
        ctx = HeadlessContext(model)

        def state_of():
            out = []
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is None:
                    self.assertIsNone(kernel.master_key_of(fobj.Geometry),
                                      f'{fobj.Attributes.Name} lost its exact master')
                    continue
                out.append((fobj.Attributes.Name, entry['sha256'],
                            repr(summary(kernel.master_of(fobj.Geometry)))))
            return tuple(sorted(out))

        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        states = [state_of()]
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        boolean._recorded(ctx, lambda: boolean.execute(ctx))
        name = next(n for n in self.ids(model) if n.startswith('Boolean_'))
        oid = self.ids(model)[name]
        states.append(state_of())
        fillet = type(commands.COMMANDS['filletedge'])()

        def apply_fillet():
            filleted = bridge.bevel_edges_occt(model.file.Objects.FindId(oid).Geometry,
                                               0.5, edge_indices=[1])
            self.assertIsNotNone(filleted, bridge.last_occt_decline())
            ctx.note_change(fillet.name)
            model.replace_geometry(oid, filleted)
        fillet._recorded(ctx, apply_fillet)
        states.append(state_of())
        self.assertIn('CYLINDER', summary(kernel.object_master(oid))[1])
        ctx.selection = [name]
        run_command(ctx, 'move', ['0,0,0', '25,0,0'])
        states.append(state_of())
        self.assertEqual(len(set(states)), 4, 'every step must change the exact masters')
        store = kernel.master_store()
        open_before = store.open_rollbacks()
        taken = []
        scope = model.rollback_scope

        def recorded_scope():
            rollback = scope()
            taken.extend([rollback.token] if rollback is not None else [])
            return rollback
        model.rollback_scope = recorded_scope
        moved_key = kernel.master_key_of(model.file.Objects.FindId(oid).Geometry)

        def failing_paste(ctx_, fragment, rehydrate):
            # The command changes the exact masters, then fails part-way.
            model.replace_geometry(oid, bridge.make_box((0, 0, 0), (1, 1, 0), 1))
            self.assertTrue(store.drop(moved_key), 'the live moved master was not dropped')
            # snapshot() may open and close its own publication-recovery scope;
            # only the command's final capture remains live during the paste.
            if taken:
                self.assertTrue(store.snapshots_equal(taken[-1], taken[-1]))
                for token in taken[:-1]:
                    with self.assertRaisesRegex(kernel.KernelError, 'absent'):
                        store.snapshots_equal(token, token)
            self.assertEqual(store.open_rollbacks(), open_before + bool(taken))
            raise RuntimeError('forced failure')
        real = commands._paste_document_fragment
        commands._paste_document_fragment = failing_paste
        try:
            with self.assertRaisesRegex(RuntimeError, 'forced failure'):
                commands._apply_document_fragment(ctx, None)
        finally:
            commands._paste_document_fragment = real
        states.append(state_of())
        self.assertEqual(states[-1], states[-2], 'rollback did not restore the exact masters')
        self.assertEqual(kernel.object_master_handle(oid)[0], moved_key)
        self.assertEqual(store.open_rollbacks(), open_before, 'the rollback scope stayed open')
        for token in taken:
            with self.assertRaisesRegex(kernel.KernelError, 'absent'):
                store.snapshots_equal(token, token)   # Rust freed the rollback capture
        return states

    def test_host_binding_set_is_retired(self):
        """A1 slice 3b: Undo/Redo and rollbacks restore bindings with no host object
        list -- the retired `ever` set must not come back."""
        self.assertFalse(hasattr(model_module, '_BINDINGS'))
        source = (ROOT / 'narwhal3d' / 'model.py').read_text()
        self.assertNotIn('"ever"', source)
        self.assertNotIn("'ever'", source)

    def test_binding_delta_header_and_refusal_raise_by_name(self):
        """The live delta's header must name this token, history and payload, and an
        apply refusal is raised by name; either way the token is released natively."""
        from narwhal3d.native_history import HistoryError
        model = published()
        ctx = HeadlessContext(model)
        model.add_object(drilled_box(), 'target', 0)
        ctx.selection = ['target']
        run_command(ctx, 'move', ['0,0,0', '5,0,0'])
        stack = ctx.undo._backend
        value = next(v for v in stack._arena.values() if getattr(v, 'masters', None))
        real, seen = stack._library, []

        class Lib:
            def __init__(self, **over):
                self.over = over

            def __getattr__(self, name):
                return self.over.get(name.rsplit('_restore_delta_', 1)[-1]) or getattr(real, name)

        def corrupt_read(token, buf, size):
            seen.append(token)
            n = real.narwhal_binding_restore_delta_read_v1(token, buf, size)
            if buf is not None and size >= 48:
                buf[16] = bytes([buf.raw[16] ^ 1])
            return n

        def stale_apply(token, changed):
            seen.append(token)
            return 14
        for over, code in (({'read_v1': corrupt_read}, 'binding_delta_header_mismatch'),
                           ({'apply_v1': stale_apply}, 'binding_delta_stale')):
            stack._library = Lib(**over)
            try:
                with self.assertRaises(HistoryError) as caught:
                    value.masters.restore_bindings()
            finally:
                stack._library = real
            self.assertEqual(caught.exception.code, code)
            self.assertLess(real.narwhal_binding_restore_delta_read_v1(seen[-1], None, 0), 0,
                            'the refused delta was not released')

    def test_failed_command_rolls_back_through_native_token(self):
        """A1 step 3: a failed command rolls the exact masters back through its native
        rollback scope, byte-identical to the pre-command state, and Rust frees the
        scope. No history capture is touched, and without a scope the restore refuses
        by name (a bare snapshot has no master route of its own)."""
        from narwhal3d.native_history import _HistoryMasters
        calls = []
        native = kernel.MasterRollback.restore_bindings

        def counted(token):
            calls.append(token.token)
            return native(token)

        def refuse(*_a, **_k):
            raise AssertionError('a rollback used a history capture')
        routes = _HistoryMasters.restore, _HistoryMasters.restore_bindings
        kernel.MasterRollback.restore_bindings = counted
        _HistoryMasters.restore = _HistoryMasters.restore_bindings = refuse
        try:
            self._rollback_chain()
            self.assertTrue(calls, 'the rollback did not use its native token')
        finally:
            kernel.MasterRollback.restore_bindings = native
            _HistoryMasters.restore, _HistoryMasters.restore_bindings = routes
        scope = model_module.NarwhalModel.rollback_scope
        model_module.NarwhalModel.rollback_scope = lambda self: None
        try:
            with self.assertRaisesRegex(kernel.KernelError, 'masters_not_history_owned'):
                self._rollback_chain()
        finally:
            model_module.NarwhalModel.rollback_scope = scope
        gc.collect()   # release the chains' Undo captures before the next test counts

    def test_late_baseline_undo_restores_its_own_exact_masters(self):
        """A1 step 2: a Boolean publication fails after a callback moved ANOTHER solid
        and dropped its live master. The pre-command baseline becomes the record's
        `before` only then; the history adopts the baseline's rollback-scope capture,
        so Undo returns that solid to its byte-identical pre-command exact master."""
        model = published()
        ctx = HeadlessContext(model)

        def state_of():
            out = []
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is None:
                    self.assertIsNone(kernel.master_key_of(fobj.Geometry),
                                      f'{fobj.Attributes.Name} lost its exact master')
                    continue
                out.append((fobj.Attributes.Name, entry['sha256'],
                            repr(summary(kernel.master_of(fobj.Geometry)))))
            return tuple(sorted(out))

        other, _ = model.add_object(drilled_box(), 'other', 0)
        model.add_object(bridge.make_box((20, 0, 0), (30, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((23, 5, -1), 1, 12), 'cutter', 0)
        before = state_of()
        old_key = kernel.master_key_of(model.file.Objects.FindId(other).Geometry)
        self.assertIn('other', [name for name, _, _ in before], 'no exact master to protect')

        def external_edit_then_fail():
            model.before_change = None
            moved = bridge.transform_geometry(model.file.Objects.FindId(other).Geometry,
                                              bridge.r3.Transform.Translation(0, 40, 0))
            model.replace_geometry(other, moved)
            self.assertTrue(kernel.master_store().drop(old_key), 'old master still held')
            raise RuntimeError('forced publication failure')
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]

        def run():
            model.before_change = external_edit_then_fail
            return boolean.execute(ctx)
        message, _ = boolean._recorded(ctx, run)
        self.assertIn('Boolean failed', message)
        self.assertNotEqual(state_of(), before, 'the callback edit did not happen')
        self.assertEqual(ctx.undo.undo_names()[0], 'External change during BooleanDifference')
        self.assertEqual(ctx.undo_last(), 'External change during BooleanDifference')
        self.assertEqual(state_of(), before, 'Undo did not restore the baseline\'s masters')

    def test_history_adopts_only_an_open_scope_once(self):
        """A baseline whose scope is closed, or a snapshot whose history payload retired,
        is refused by name -- never captured late from the present state."""
        from narwhal3d.native_history import HistoryError
        model = published()
        history = History(model)
        with kernel.master_rollback() as scope:
            stale = model.baseline(scope)
        history.stack.begin('Stale')
        with self.assertRaises(HistoryError) as caught:
            history.stack.capture(stale)
        self.assertEqual(caught.exception.code, 'masters_rollback_closed')
        history.stack.abandon()
        snap = model.snapshot()
        history.stack.begin('Once')
        self.assertTrue(history.stack.capture(snap))
        history.stack.abandon()
        history.stack.clear()
        gc.collect()
        history.stack.begin('Twice')
        with self.assertRaises(HistoryError) as caught:
            history.stack.capture(snap)
        self.assertEqual(caught.exception.code, 'masters_capture_retired')
        history.stack.abandon()

    def test_rollback_token_is_freed_natively_and_refuses_by_name(self):
        store = kernel.master_store()
        open_before = store.open_rollbacks()
        outer = kernel.master_rollback()
        inner = kernel.master_rollback()       # never released by the host
        self.assertEqual(store.open_rollbacks(), open_before + 2)
        outer.release()
        self.assertEqual(store.open_rollbacks(), open_before, 'Rust freed the nested scope')
        with self.assertRaisesRegex(kernel.KernelError, 'absent'):
            store.rollback_restore(inner.token, whole=True)
        inner.release()                        # already freed with its enclosing scope
        # Named keys come back exactly even for a master no object is bound to.
        proxy = drilled_box()
        key = kernel.master_key_of(proxy)
        entry = kernel.master_store_entry(proxy)
        with kernel.master_rollback() as scope:
            self.assertTrue(store.drop(key))
            self.assertIsNone(kernel.master_store_entry(proxy))
            self.assertEqual(scope.restore([key]), 1)
        self.assertEqual(kernel.master_store_entry(proxy), entry)
        self.assertEqual(store.open_rollbacks(), open_before)

    def test_history_restore_refuses_by_name(self):
        """A retired payload's capture cannot be restored: the history refuses by name."""
        from narwhal3d.native_history import HistoryError
        model = published()
        ctx = HeadlessContext(model)
        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        ctx.selection = ['target']
        run_command(ctx, 'move', ['0,0,0', '5,0,0'])
        stack = ctx.undo._backend
        value = next(v for v in stack._arena.values() if getattr(v, 'masters', None))
        snap = value.masters
        ctx.undo.clear()
        gc.collect()
        with self.assertRaises(HistoryError) as caught:
            snap.restore_bindings()
        self.assertIn(caught.exception.code, ('invalid_payload',))
        with self.assertRaises(HistoryError) as caught:
            snap.restore(['m-any'])
        self.assertEqual(caught.exception.code, 'invalid_payload')
        # A snapshot no history registered has no master route: refused by name.
        with self.assertRaisesRegex(kernel.KernelError, 'masters_not_history_owned'):
            model.restore(model.snapshot())

    def test_native_adapter_edits_release_bindings(self):
        """The #234 adapter deletes through rhino3dm's ORIGINAL callables (no table hook),
        marks the registry natively and PUBLISHES the new membership (the registry's
        `index` operation with the NWIDX02 witness the adapter sends). A1 step 4: that
        publication itself derives the bindings in application_core; the Python
        projection (`note_native_edit`) writes none."""
        model = published()
        first, _ = model.add_object(drilled_box(), 'first', 0)
        second, _ = model.add_object(drilled_box(), 'second', 0)
        third, _ = model.add_object(drilled_box(), 'third', 0)
        model.snapshot()
        kept = kernel.object_master_handle(third)
        delete = model_module.SDK_ORIGINALS['delete']
        delete(model.file.Objects, first)
        model._object_registry.mark([first], moved=True)
        self.assertIsNotNone(kernel.object_master_handle(first), 'unbound before publication')
        model._object_registry.sync()                  # the adapter's publish_index
        self.assertIsNone(kernel.object_master_handle(first),
                          'the native publication did not release the binding')
        before = kernel.master_store().stats()['objects']
        model_module.note_native_edit([first], moved=True)
        self.assertEqual(kernel.master_store().stats()['objects'], before)
        self.assertEqual(kernel.object_master_handle(third), kept)
        # Unknown extent: reconciled at the next snapshot, before it captures bindings.
        delete(model.file.Objects, second)
        model._object_registry.mark([second], moved=True)
        model_module.note_native_edit(None, moved=True)
        self.assertIsNotNone(kernel.object_master_handle(second))
        model.snapshot()
        self.assertIsNone(kernel.object_master_handle(second), 'snapshot reconciliation')
        self.assertEqual(kernel.object_master_handle(third), kept)

    def test_native_add_binds_from_the_published_witness(self):
        """An object added through rhino3dm's ORIGINAL Add (no Python hook) is bound by
        the next native publication, from the master key the NWIDX02 witness carries."""
        model = published()
        model.add_object(drilled_box(), 'anchor', 0)
        model.snapshot()
        attributes = model_module.r3.ObjectAttributes()
        oid = str(model_module.SDK_ORIGINALS['add'](model.file.Objects, drilled_box(), attributes))
        model._object_registry.mark([oid], moved=True)
        self.assertIsNone(kernel.object_master_handle(oid), 'bound before publication')
        model._object_registry.sync()
        key = kernel.master_key_of(model.file.Objects.FindId(oid).Geometry)
        self.assertIsNotNone(key)
        self.assertEqual(kernel.object_master_handle(oid),
                         (key, kernel.master_store().info(key)[0]))

    def test_a_key_that_is_not_live_binds_nothing(self):
        """Python names WHICH object changed; application_core reads its key itself,
        and a key with no live master binds nothing (never a guessed handle)."""
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        self.assertIsNotNone(kernel.object_master_handle(oid), 'add did not bind at once')
        geometry = model.file.Objects.FindId(oid).Geometry
        geometry.SetUserString(kernel.MASTER_KEY, 'm-not-a-live-master')
        registry = model._object_registry
        registry.native.publish_masters([oid], registry.observer.masters(model.file, [oid]))
        self.assertIsNone(kernel.object_master_handle(oid))

    def test_candidate_publication_never_unbinds_the_document(self):
        """A candidate shares the document's UUIDs; ITS native publication of a removal
        must not release the document's bindings (only the binding holder's counts)."""
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        handle = kernel.object_master_handle(oid)
        candidate = library_geometry._clone_subset(model)
        model_module.SDK_ORIGINALS['delete'](candidate.file.Objects, oid)
        candidate._object_registry.mark([oid], moved=True)
        candidate._object_registry.sync()
        self.assertEqual(kernel.object_master_handle(oid), handle)

    def test_candidate_models_never_rebind_the_document(self):
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        handle = kernel.object_master_handle(oid)
        self.assertIsNotNone(handle)
        # A library candidate is the document re-decoded: the SAME UUIDs with fresh
        # masters, and rows it then deletes. None of it may touch the document's bindings.
        candidate = library_geometry._clone_subset(model)
        copied = candidate.file.Objects.FindId(oid)
        self.assertIsNotNone(copied)
        self.assertNotEqual(kernel.master_key_of(copied.Geometry), handle[0])
        self.assertTrue(candidate.remove_object(oid))
        candidate.snapshot()
        self.assertEqual(kernel.object_master_handle(oid), handle)

    def test_candidate_undo_never_restores_its_bindings_into_the_document(self):
        """A1 step 5: a candidate is `other` natively, so its own Undo history never
        returns ITS record's bindings (fresh masters, same UUIDs) to the document."""
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        candidate = library_geometry._clone_subset(model)
        history = History(candidate)
        history.step('Delete', lambda: candidate.remove_object(oid))
        # The document moves on after the candidate's record: Undo there must not put
        # the document's object back to the binding that record captured.
        self.assertTrue(model.replace_geometry(oid, drilled_box()))
        handle = kernel.object_master_handle(oid)
        self.assertIsNotNone(handle)
        self.assertEqual(history.undo(), 'Delete')
        self.assertIsNotNone(candidate.file.Objects.FindId(oid))
        self.assertEqual(kernel.object_master_handle(oid), handle)

    def test_a_refused_claim_is_never_ownership(self):
        """A role read that is stale by the claim (`claim` read, then refused natively)
        leaves the model without the bindings: claim_bindings answers False."""
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        handle = kernel.object_master_handle(oid)
        candidate = library_geometry._clone_subset(model)
        native = candidate._object_registry.native
        with mock.patch.object(native, 'binding_role', return_value='claim'):
            self.assertFalse(model_module.claim_bindings(candidate))
        self.assertEqual(kernel.object_master_handle(oid), handle)

    def test_published_document_claims_at_its_first_edit(self):
        """A1 step 5: a model the application state names but has not claimed for yet
        (`designate_document` only) takes the bindings at its first edit."""
        previous = published()
        old, _ = previous.add_object(drilled_box(), 'old', 0)
        successor = NarwhalModel()
        state.app_state.model, state.app_state.ctx = successor, commands.NarwhalContext(successor)
        try:
            self.assertIsNotNone(kernel.object_master_handle(old), 'designation alone claimed')
            oid, _ = successor.add_object(drilled_box(), 'new', 0)
            self.assertIsNotNone(kernel.object_master_handle(oid), 'the first edit did not claim')
            self.assertIsNone(kernel.object_master_handle(old))
        finally:
            published()

    def test_headless_most_recently_edited_model_owns_the_bindings(self):
        """A1 step 5, owner decision: with no application state the model most recently
        edited owns the bindings (a NEW process that never imports `narwhal3d.state`)."""
        result = subprocess.run([sys.executable, '-B', '-c', HEADLESS_CHILD], cwd=ROOT,
                                capture_output=True, text=True, timeout=600)
        self.assertEqual(result.returncode, 0, result.stdout[-3000:] + result.stderr[-3000:])
        self.assertIn('HEADLESS-CHILD OK', result.stdout)

    def test_document_switch_releases_previous_bindings(self):
        old = published()
        oid, _ = old.add_object(drilled_box(), 'old', 0)
        self.assertIsNotNone(kernel.object_master_handle(oid))
        new = published()                                              # File > New
        fresh, _ = new.add_object(drilled_box(), 'new', 0)
        self.assertIsNotNone(kernel.object_master_handle(fresh))
        self.assertIsNone(kernel.object_master_handle(oid), 'a closed document stays bound')

    def test_published_document_binds_without_an_edit(self):
        # Built while another model is the document, so nothing bound it yet (a reopened
        # or imported model); publishing it alone must bind -- no edit, no snapshot.
        model = NarwhalModel()
        oid, _ = model.add_object(drilled_box(), 'opened', 0)
        self.assertIsNone(kernel.object_master(oid), 'a candidate model wrote bindings')
        published(model)
        master = kernel.object_master(oid)
        self.assertIsNotNone(master, 'set_model left the published document unbound')
        self.assertEqual(summary(master)[1], {'PLANE': 6, 'CYLINDER': 1})

    def test_closed_document_releases_its_bindings(self):
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        self.assertIsNotNone(kernel.object_master_handle(oid))
        # `set_model` (File > New) now claims the bindings at once, which releases these
        # before any collection (test_published_document_binds_without_an_edit). The holder's
        # GC release covers an owner dropped with NO successor claim, so drop it that way.
        successor = NarwhalModel()
        state.app_state.model, state.app_state.ctx = successor, commands.NarwhalContext(successor)
        try:
            del model
            gc.collect()
            self.assertIsNone(kernel.object_master_handle(oid), 'a dead document pins masters')
        finally:
            published()

    def test_bound_master_is_collected_once_unbound(self):
        if kernel.master_lifetime() is None:
            self.skipTest('native master lifetime is not qualified on this host')
        model = published()
        geom = drilled_box()
        key = kernel.master_key_of(geom)
        oid, _ = model.add_object(geom, 'part', 0)
        del geom
        # An unreconciled delete: the store refuses to drop the still-bound key ...
        model_module.SDK_ORIGINALS['delete'](model.file.Objects, oid)
        model._object_registry.mark([oid], moved=True)
        gc.collect()
        kernel.collect_masters()
        self.assertTrue(kernel.master_held(key), 'a bound master was dropped')
        # ... and collects it once the next snapshot releases the binding.
        model.snapshot()
        gc.collect()
        kernel.collect_masters()
        self.assertFalse(kernel.master_held(key), 'an unbound released master leaked')

    def test_save_new_process_reload_binds_every_object(self):
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        plain, _ = model.add_object(bridge.make_box((20, 0, 0), (1, 1, 0), 1), 'plain', 0)
        expected = {oid: list(summary(kernel.object_master(oid))), plain: None}
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'bound.narwhal'
            self.assertTrue(doc.save_model(model, target))
            (Path(folder) / 'expected.json').write_text(json.dumps(expected))
            result = subprocess.run(_rerun_command() + _child_args('--reload-child', folder),
                                    capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout[-3000:] + result.stderr[-3000:])
        self.assertIn('RELOAD-CHILD OK', result.stdout)


HEADLESS_CHILD = r"""
import sys
sys.path.insert(0, '.')
from narwhal3d import bridge, kernel
from narwhal3d.model import NarwhalModel
assert 'narwhal3d.state' not in sys.modules, 'the headless child imported the application state'
def part(x):
    box = bridge.make_box((x, 0, 0), (10, 10, 0), 10)
    return bridge.boolean_brep(box, bridge.make_cylinder((x + 3, 5, -1), 1, 12), 'DIFFERENCE')
bound = lambda oid: kernel.object_master_handle(oid) is not None
first, second = NarwhalModel(), NarwhalModel()
a, _ = first.add_object(part(0), 'a', 0)
assert bound(a), 'the first edited model did not claim'
b, _ = second.add_object(part(20), 'b', 0)
assert (bound(a), bound(b)) == (False, True), 'the most recently edited model does not own'
first.add_object(part(40), 'a2', 0)
assert (bound(a), bound(b)) == (True, False), 'an earlier model did not reclaim at its edit'
print('HEADLESS-CHILD OK')
"""


def reload_child(folder):
    """A NEW process: open the saved document through the production publication."""
    folder = Path(folder)
    source = folder / 'bound.narwhal'
    expected = json.loads((folder / 'expected.json').read_text())
    model = doc.load_model(source)
    doc.commit_model(state.app_state, model, str(source))
    failures = []
    for oid, want in expected.items():
        fobj = model.file.Objects.FindId(oid)
        handle = kernel.object_master_handle(oid)
        if want is None:
            if handle is not None:
                failures.append(f'{oid} names no master but is bound to {handle}')
            continue
        key = kernel.master_key_of(fobj.Geometry)
        if handle is None or handle[0] != key:
            failures.append(f'{oid} bound to {handle}; its geometry names {key}')
            continue
        got = list(summary(kernel.object_master(oid)))
        if got != want:
            failures.append(f'{oid} master {got} != saved {want}')
    # A library candidate of the same file (same UUIDs) must not take the bindings.
    handles = {oid: kernel.object_master_handle(oid) for oid in expected}
    candidate = doc.load_model(source)
    doc.commit_masters(candidate)
    if {oid: kernel.object_master_handle(oid) for oid in expected} != handles:
        failures.append('a candidate load rebound the document objects')
    print('\n'.join(failures) or 'RELOAD-CHILD OK')
    return 1 if failures else 0


MUTANTS = [
    # The native history never adopts a record's exact master capture.
    ('narwhal3d/native_history.py', '            self._adopt_masters(payload, value)',
     '            pass'),
    # A late baseline is captured from the present instead of its rollback scope.
    ('narwhal3d/native_history.py',
     '                      rollback=getattr(value.masters, "token", None))',
     '                      rollback=None)'),
    # A pre-command baseline does not carry its command's rollback scope.
    ('narwhal3d/model.py', '        out.masters = rollback\n', '        pass\n'),
    # The Boolean publication baseline is a bare snapshot again.
    ('narwhal3d/commands.py', '        baseline = model.baseline(rollback)\n        stack = ',
     '        baseline = model.snapshot()\n        stack = '),
    # A snapshot whose payload retired is re-captured late instead of refused.
    ('narwhal3d/native_history.py',
     '            raise HistoryError("masters_capture_retired")', '            pass'),
    # A bare snapshot restores without any master route instead of refusing.
    ('narwhal3d/model.py',
     '        if masters is None and getattr(kernel, "_STORE", None) is not None:',
     '        if False:'),
    # Undo no longer restores the record's native capture.
    ('narwhal3d/model.py', "kernel.master_store_restore(masters, (entry['geometry'] for",
     "(lambda *a: 0)(masters, (entry['geometry'] for"),
    # A stale decoded shape is served for a handle the store no longer holds.
    ('narwhal3d/kernel/__init__.py',
     '        return None  # the authority holds no master',
     '        return next((v for (k, _g), v in _DECODED.items() if k == key), None)  #'),
    # The history restore drops the key list (entries are not reinstated).
    ('narwhal3d/native_history.py',
     'return self._stack.restore_masters(self._payload, data, b"")[0] if data else 0',
     'return self._stack.restore_masters(self._payload, b"", b"")[0] if data else 0'),
    # -- A1 slice 3b: Undo/Redo bindings through the native capture-owned delta --
    # The delta is prepared, read and released but never applied.
    ('narwhal3d/native_history.py',
     '                status = apply(token.value, ctypes.byref(changed))',
     '                status = 0'),
    # The delta is applied against a released (stale) token.
    ('narwhal3d/native_history.py',
     '                status = apply(token.value, ctypes.byref(changed))',
     '                release(token.value)\n                status = apply(token.value, ctypes.byref(changed))'),
    # The delta's header is not checked against this history and payload.
    ('narwhal3d/native_history.py',
     '"<IIQQQ", buf.raw) != (1, 48, token.value, self._handle, payload):',
     '"<IIQQQ", buf.raw) is None:'),
    # A refused delta is swallowed instead of raised by name.
    ('narwhal3d/native_history.py',
     '                if status:\n                    raise refuse(status)\n            finally:',
     '                pass\n            finally:'),
    # Undo/Redo routes bindings nowhere (the kernel glue does nothing).
    ('narwhal3d/kernel/__init__.py', '    return route()\n', '    return 0\n'),
    # A refusal is swallowed instead of raised by name.
    ('narwhal3d/native_history.py', '                raise HistoryError(code)',
     '                return 0, 0'),
    # A changed copy rewrites the shared key instead of publishing a new one.
    ('narwhal3d/kernel/__init__.py', '    key = f"m-{uuid.uuid4().hex}"\n    _publish_master(key, shape)',
     '    key = master_key_of(proxy) or f"m-{uuid.uuid4().hex}"\n    _evict(key)\n'
     '    _publish_master(key, shape)'),
    # -- production object-binding publication points (A1 step 4): each dropped --
    # Add / paste / replace / delete no longer publishes the object.
    ('narwhal3d/model.py', '            _publish_masters(m, [oid])\n            return',
     '            return'),
    # A snapshot does not publish the document before its record captures bindings.
    ('narwhal3d/document_object_registry.py',
     '            model._publish_snapshot_masters(master_index)\n', '            pass\n'),
    # The whole-document publication no longer releases what it does not list.
    # A claim takes the bindings but publishes nothing.
    ('narwhal3d/model.py', '                if publish and not registry.suspended else b"")',
     '                if False else b"")'),
    # A model application_core allows a claim (the published document, or headless the
    # most recently edited one) never claims.
    ('narwhal3d/model.py', '    if claim or role == "claim":', '    if claim:'),
    # A refused claim is treated as the bindings' owner.
    ('narwhal3d/model.py', '        if not registry.native.claim_masters(data):\n            return None',
     '        registry.native.claim_masters(data)'),
    # The observer's witness is not what the registry receives for a named object.
    ('narwhal3d/model.py', 'registry.native.publish_masters(ids, registry.observer.masters(model.file, ids))',
     'registry.native.publish_masters(ids, registry.observer.masters(model.file, ()))'),
    # Undo/Redo does not return objects to the record's bindings.
    ('narwhal3d/model.py', '            binding.restore_bindings(masters)', '            pass'),
    # Publishing a document (File > Open / New) does not claim its bindings.
    ('narwhal3d/state.py', '            _model_module.claim_bindings(model)\n            grip_vis',
     '            pass\n            grip_vis'),
    # The application state's model is never named natively as the published document.
    ('narwhal3d/state.py', '            _model_module.designate_document(value)', '            pass'),
    # A committed reload does not bind the reopened document.
    ('narwhal3d/narwhal_document.py', '        sys.modules[type(model).__module__].claim_bindings(model)',
     '        pass'),
    # Any model -- a library candidate too -- drives the document's bindings.
    ('narwhal3d/model.py', '    if role == "other":\n        return None',
     '    if False:\n        return None'),
    # A released master still bound at collection time is forgotten, never collected.
    ('narwhal3d/kernel/__init__.py', '                _MASTER_DEFERRED.add(key)',
     '                pass'),
    # -- A1 step 3: failed-command rollback through a native rollback scope --
    # The rollback scope drops the key list (entries are not reinstated).
    ('narwhal3d/kernel/__init__.py',
     "return master_store().rollback_restore(self.token, keys=data)[0] if data else 0",
     "return master_store().rollback_restore(self.token, keys=b'')[0] if data else 0"),
    # The rollback scope leaves the bindings as the command left them.
    ('narwhal3d/kernel/__init__.py',
     "        return master_store().rollback_restore(self.token, whole=2)[1]",
     "        return 0"),
    # Closing a scope no longer frees its capture natively.
    ('narwhal3d/kernel/__init__.py', '                master_store().rollback_release(token)',
     '                pass'),
    # A rollback ignores its scope (the bare baseline has no route).
    ('narwhal3d/model.py',
     "        masters = rollback if rollback is not None else getattr(snap, 'masters', None)",
     "        masters = getattr(snap, 'masters', None)"),
    # The failed paste rolls back without its scope.
    ('narwhal3d/commands.py', '        ctx.model.restore(before, rollback)\n        materials',
     '        ctx.model.restore(before)\n        materials'),
    # The failed paste never closes its scope.
    ('narwhal3d/commands.py', '    finally:\n        if rollback is not None:\n            rollback.release()\n\n\ndef _remove_clipboard',
     '    finally:\n        pass\n\n\ndef _remove_clipboard'),
]


def _rerun_command():
    """Re-run this suite (without --mutations) in the interpreter running it now."""
    try:
        import bpy
    except ImportError:
        return [sys.executable, '-B', __file__]
    return [bpy.app.binary_path, '-b', '--factory-startup', '--python-exit-code', '1',
            '--python', __file__]


def _child_args(*args):
    try:
        import bpy  # noqa: F401
    except ImportError:
        return list(args)
    return ['--', *args]


def run_mutations():
    failures = []
    for rel, old, new in MUTANTS:
        path = ROOT / rel
        source = path.read_text()
        assert source.count(old) == 1, (rel, old)
        path.write_text(source.replace(old, new))
        try:
            result = subprocess.run(_rerun_command(), capture_output=True, text=True)
        finally:
            path.write_text(source)
        verdict = 'RED' if result.returncode else 'GREEN (survived!)'
        print(f'mutant {rel} [{new.splitlines()[0][:60]}]: {verdict}')
        if not result.returncode:
            failures.append(rel)
    return failures


if __name__ == '__main__':
    argv = sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else sys.argv[1:]
    if '--mutations' in argv:
        sys.exit(1 if run_mutations() else 0)
    if '--reload-child' in argv:
        sys.exit(reload_child(argv[argv.index('--reload-child') + 1]))
    outcome = unittest.main(argv=[sys.argv[0]], exit=False).result
    sys.exit(0 if outcome.wasSuccessful() else 1)
