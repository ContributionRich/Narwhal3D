"""The native master/recipe store is the AUTHORITY for exact masters, under one Undo.

application_core (`master_store.rs`) owns, per master key, the exact OCCT BinTools bytes,
their SHA256, the wrapper type and the recipe tree, AND which document object is bound to
which master handle (key, generation). There is no Python master registry: Python holds
handles and a decoded-shape cache keyed by the exact handle. Each Undo record carries a
native copy-on-write capture of entries and bindings, so Undo/Redo restores the exact master
even after the decoded cache AND the live native entry are gone.

Proven on a real producer -- box MINUS cylinder, 7 faces {PLANE:6, CYLINDER:1} -- through
boolean -> Undo -> Redo -> Undo -> save -> reload -> STEP.

Run: python3.13 <this> [--mutations]   (or under blender -b ... --python <this> -- --mutations)
"""
from pathlib import Path
import hashlib
import subprocess
import uuid
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d import bridge, kernel, narwhal_document as doc  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402


def summary(shape):
    return (round(ob.volume(shape), 9), dict(ob.face_types(shape)), ob.is_airtight(shape))


def x_range(shape):
    from OCP.BRepBndLib import BRepBndLib
    from OCP.Bnd import Bnd_Box
    box = Bnd_Box()
    BRepBndLib.Add_s(shape, box)
    return box.CornerMin().X(), box.CornerMax().X()


def drilled_box():
    box = bridge.make_box((0, 0, 0), (10, 10, 0), 10)
    return bridge.boolean_brep(box, bridge.make_cylinder((3, 5, -1), 1, 12), 'DIFFERENCE')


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
        snapshot = kernel.master_store_snapshot()
        kernel._evict(key)
        self.assertIsNone(kernel.master_of(proxy))
        snapshot.restore([key])
        self.assertIsNone(kernel.master_of(proxy), 'an opaque value is never decoded')

    def test_object_identity_add_copy_delete_undo_redo(self):
        model = NarwhalModel()
        empty = model.snapshot()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)
        kernel.bind_object(oid, model.file.Objects.FindId(oid).Geometry)   # add hook
        self.assertEqual(kernel.object_master_handle(oid),
                         (self.key, kernel.master_store().info(self.key)[0]))
        # Paste: the copy binds the same immutable handle ...
        copy_id, _ = model.add_object(self.geometry.Duplicate(), 'Copy', 0)
        kernel.copy_object_master(oid, copy_id)
        added = model.snapshot()
        # ... and stays independent: moving the copy rebinds ONLY the copy.
        moved = bridge.transform_geometry(model.file.Objects.FindId(copy_id).Geometry,
                                          bridge.r3.Transform.Translation(50, 0, 0))
        self.assertTrue(model.replace_geometry(copy_id, moved))
        kernel.bind_object(copy_id, model.file.Objects.FindId(copy_id).Geometry)
        self.assertNotEqual(kernel.object_master_handle(copy_id)[0], self.key)
        original = kernel.object_master(oid)
        self.assertEqual(summary(original), self.expected)
        self.assertLess(x_range(original)[1], 11, 'the source did not move')
        self.assertGreater(x_range(kernel.object_master(copy_id))[0], 49)
        # A key a live object is bound to is never collected from under it.
        self.assertFalse(kernel.master_store().drop(self.key))
        self.assertIs(kernel.object_master(oid), original)
        # Delete both: unbound, and the original's master collected everywhere live.
        for item in (oid, copy_id):
            self.assertTrue(model.remove_object(item))
            self.assertTrue(kernel.unbind_object(item))                       # delete hook
        deleted = model.snapshot()
        kernel._evict(self.key)
        self.assertEqual(kernel.master_store().info(self.key)[0], 0)
        self.assertIsNone(kernel.object_master(oid))
        ids = (oid, copy_id)

        def restore(snap):                    # model.restore + the bindings hook
            model.restore(snap)
            kernel.master_store_restore(snap.masters, (), objects=ids)

        restore(added)                                                     # Undo
        self.assertEqual(kernel.object_master_handle(oid)[0], self.key)
        self.assertEqual(kernel.object_master_handle(copy_id)[0], self.key)
        self.assertEqual(summary(kernel.object_master(copy_id)), self.expected)
        restore(deleted)                                                   # Redo
        self.assertIsNone(kernel.object_master_handle(oid))
        restore(added)
        restore(empty)                                                     # Undo past add
        self.assertIsNone(kernel.object_master_handle(oid))
        self.assertIsNone(kernel.object_master_handle(copy_id))

    def test_object_identity_survives_save_reload(self):
        model = NarwhalModel()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'bound.narwhal'
            self.assertTrue(doc.save_model(model, target))
            kernel.forget_masters()                     # a new process: nothing survives
            self.assertEqual(kernel.master_store().stats()['objects'], 0)
            reopened = doc.load_model(target)
            doc.commit_masters(reopened)
            for item in reopened.file.Objects:          # reload hook: ids are stable
                kernel.bind_object(item.Attributes.Id, item.Geometry)
            self.assertEqual(summary(kernel.object_master(oid)), self.expected)
            self.assertIsNone(kernel.object_master(uuid.uuid4()))

    def test_undo_redo_save_reload_step_restores_from_native_records(self):
        model = NarwhalModel()
        model.snapshot()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)
        with_boolean = model.snapshot()
        self.assertTrue(model.remove_object(oid))
        deleted = model.snapshot()
        # The collector reclaims the master everywhere: cache and live native entry.
        kernel._evict(self.key)
        self.assertFalse(any(k == self.key for k, _ in kernel._DECODED))
        self.assertEqual(kernel.master_store().info(self.key)[0], 0)

        model.restore(with_boolean)                                   # Undo
        proxy = model.file.Objects.FindId(oid).Geometry
        restored = kernel.master_of(proxy)
        self.assertIsNotNone(restored, 'Undo lost the exact master')
        self.assertEqual(summary(restored), self.expected)
        self.assertIsNone(kernel.honesty_problem(proxy))
        model.restore(deleted)                                        # Redo
        self.assertIsNone(model.file.Objects.FindId(oid))
        kernel._evict(self.key)
        model.restore(with_boolean)                                   # Undo again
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


MUTANTS = [
    # Undo no longer restores the record's native capture.
    ('narwhal3d/model.py', 'kernel.master_store_restore(snap.masters,',
     '(lambda *a: 0)(snap.masters,'),
    # A stale decoded shape is served for a handle the store no longer holds.
    ('narwhal3d/kernel/__init__.py',
     '        return None  # the authority holds no master',
     '        return next((v for (k, _g), v in _DECODED.items() if k == key), None)  #'),
    # Undo forgets the record's object bindings.
    ('narwhal3d/kernel/__init__.py', '        snapshot.restore_objects(objects)', '        pass'),
    # A changed copy rewrites the shared key instead of publishing a new one.
    ('narwhal3d/kernel/__init__.py', '    key = f"m-{uuid.uuid4().hex}"\n    _publish_master(key, shape)',
     '    key = master_key_of(proxy) or f"m-{uuid.uuid4().hex}"\n    _evict(key)\n'
     '    _publish_master(key, shape)'),
]


def _rerun_command():
    """Re-run this suite (without --mutations) in the interpreter running it now."""
    try:
        import bpy
    except ImportError:
        return [sys.executable, '-B', __file__]
    return [bpy.app.binary_path, '-b', '--factory-startup', '--python-exit-code', '1',
            '--python', __file__]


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
    outcome = unittest.main(argv=[sys.argv[0]], exit=False).result
    sys.exit(0 if outcome.wasSuccessful() else 1)
