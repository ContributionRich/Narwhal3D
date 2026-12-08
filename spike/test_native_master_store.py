"""The native master/recipe store is the AUTHORITY for exact masters, under one Undo.

application_core (`master_store.rs`) owns, per master key, the exact OCCT BinTools bytes,
their SHA256, the wrapper type and the recipe tree. Python keeps only a decoded-shape
cache. Each Undo record carries a native copy-on-write capture, so Undo/Redo restores the
exact master even after the process-local cache AND the live native entry are gone.

Proven on a real producer -- box MINUS cylinder, 7 faces {PLANE:6, CYLINDER:1} -- through
boolean -> Undo -> Redo -> Undo -> save -> reload -> STEP.

Run: blender -b --factory-startup --python-exit-code 1 --python <this> [-- --mutations]
"""
from pathlib import Path
import hashlib
import subprocess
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

    def test_native_store_not_python_cache_is_the_authority(self):
        # A cache miss decodes the exact native bytes ...
        kernel._MASTERS.pop(self.key)
        decoded = kernel.master_of(self.geometry)
        self.assertIsNot(decoded, self.master)
        self.assertEqual(summary(decoded), self.expected)
        # ... and a cached shape the store no longer holds is NOT a master.
        kernel.master_store().drop(self.key)
        self.assertIn(self.key, kernel._MASTERS)
        self.assertIsNone(kernel.master_of(self.geometry))
        self.assertIn('NO master is registered', kernel.honesty_problem(self.geometry) or '')

    def test_undo_redo_save_reload_step_restores_from_native_records(self):
        model = NarwhalModel()
        model.snapshot()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)
        with_boolean = model.snapshot()
        self.assertTrue(model.remove_object(oid))
        deleted = model.snapshot()
        # The collector reclaims the master everywhere: cache and live native entry.
        kernel._evict(self.key)
        self.assertNotIn(self.key, kernel._MASTERS)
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
    # The Python cache becomes the authority again.
    ('narwhal3d/kernel/__init__.py', '    if not generation:\n        # The authority',
     '    if not generation and key not in _MASTERS:\n        # The authority'),
]


def run_mutations():
    failures = []
    for rel, old, new in MUTANTS:
        path = ROOT / rel
        source = path.read_text()
        assert source.count(old) == 1, (rel, old)
        path.write_text(source.replace(old, new))
        try:
            result = subprocess.run([sys.executable, '-b', '--factory-startup',
                                     '--python-exit-code', '1', '--python', __file__],
                                    capture_output=True, text=True)
        finally:
            path.write_text(source)
        verdict = 'RED' if result.returncode else 'GREEN (survived!)'
        print(f'mutant {rel}: {verdict}')
        if not result.returncode:
            failures.append(rel)
    return failures


if __name__ == '__main__':
    argv = sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else []
    if '--mutations' in argv:
        sys.exit(1 if run_mutations() else 0)
    outcome = unittest.main(argv=[sys.argv[0]], exit=False).result
    sys.exit(0 if outcome.wasSuccessful() else 1)
