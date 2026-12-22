#!/usr/bin/env python3
"""Native exact Open comparison profiling and focused regression checks."""
from pathlib import Path
import hashlib
import json
import inspect

import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d import bridge, kernel, native_document
from narwhal3d.kernel import occt_backend as ob
import rhino3dm as r3


def profile_pair(a, b):
    """Diagnostic timing of the native shared-intersection exclusive-volume proof."""
    start = time.perf_counter()
    result = ob._document_differences(a, b, 0)
    return list(result.volumes), {'native_pair': time.perf_counter() - start,
                                  'retried': result.retried}


def profile_archive(source):
    ob.document_validation_threads()
    before = hashlib.sha256(Path(source).read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix='exact-open-profile-') as directory:
        root = Path(directory) / 'payload'
        native_document.unpack(source, root)
        manifest = json.loads((root / 'manifest.json').read_text())
        document = r3.File3dm.Read(str(root / 'document.3dm'))
        objects = {str(obj.Attributes.Id): obj for obj in document.Objects}
        for record in manifest['masters']:
            obj = objects[record['object_id']]
            if obj.Attributes.Name not in ('Extrusion1', 'Extrusion3'):
                continue
            master = ob.shape_from_bytes((root / record['member']).read_bytes(), record['wrapper_type'])
            proxy = ob.shape_from_brep_data(bridge.brep_data(obj.Geometry),
                                          sew_tolerance=document.Settings.ModelAbsoluteTolerance)
            correlation = ob._nurbs_convert(master)
            print('PROFILE OBJECT', obj.Attributes.Name, ob.face_types(master), flush=True)
            if '--bounds-only' not in sys.argv:
                values, phases = profile_pair(correlation, proxy)
                print('PAIR', obj.Attributes.Name, values, phases, flush=True)
            for label, shape in (('master', master), ('proxy', proxy),
                                 ('recipe', ob.from_recipe(kernel.recipe_of(obj.Geometry)))):
                encoded = bytes(ob.shape_to_bytes(shape, triangles=False))
                print('EXACT BYTES', obj.Attributes.Name, label, len(encoded),
                      hashlib.sha256(encoded).hexdigest(), flush=True)
                start = time.perf_counter()
                box = ob.tight_bbox(shape)
                print('BOUNDS', obj.Attributes.Name, label, time.perf_counter()-start, box, flush=True)
                if label == 'master':
                    start = time.perf_counter()
                    candidate = ob.tight_bbox(shape, parallel=True)
                    print('BOUNDS PARALLEL', obj.Attributes.Name,
                          time.perf_counter()-start, candidate, flush=True)
                    assert all(abs(a-b) < 1e-10 for x,y in zip(box,candidate) for a,b in zip(x,y))
    assert hashlib.sha256(Path(source).read_bytes()).hexdigest() == before


def profile_open(source):
    from narwhal3d import narwhal_document as doc
    start = time.perf_counter()
    model = doc.load_model(source)
    print('OPEN FULL', source, time.perf_counter()-start,
          'masters', len(model._native_master_bindings), flush=True)


class ExactBoundsTests(unittest.TestCase):
    def test_native_results_and_mutation(self):
        ob.document_validation_threads()
        # A non-uniform scale goes through OCCT's general (GTransform) route natively.
        shape = ob.transform(ob.from_recipe({"kind": "sphere", "radius": 1.0}),
                             (2, 0, 0, 0, 0, 3, 0, 0, 0, 0, 4, 0, 0, 0, 0, 1), recognise=False)
        serial = ob.tight_bbox(shape)
        parallel = ob.tight_bbox(shape, parallel=True)
        for actual, expected in zip((*parallel[0], *parallel[1]), (-2, -3, -4, 2, 3, 4)):
            self.assertAlmostEqual(actual, expected, places=6)
        for a, b in zip((*serial[0], *serial[1]), (*parallel[0], *parallel[1])):
            self.assertAlmostEqual(a, b, places=10)
        shape.Move(ob.NativePlacement((1, 0, 0, 10, 0, 1, 0, -20, 0, 0, 1, 30)))
        moved = ob.tight_bbox(shape, parallel=True)
        for point, original in zip(moved, parallel):
            for actual, expected, delta in zip(point, original, (10, -20, 30)):
                self.assertAlmostEqual(actual, expected + delta, places=8)

    def test_bbox_forwards_explicit_parallel_only(self):
        shape = ob._nurbs_convert(ob.from_recipe({"kind": "sphere", "radius": 2}))
        with patch.object(ob, '_native_bounds', return_value='native bounds') as exact:
            self.assertEqual(ob.tight_bbox(shape, parallel=True), 'native bounds')
            self.assertEqual(exact.call_args.kwargs, {'parallel': True})
            self.assertEqual(ob.tight_bbox(shape), 'native bounds')
            self.assertEqual(exact.call_args.kwargs, {'parallel': False})

    def test_worker_full_checks_use_bounded_parallelism(self):
        from narwhal3d import document_worker as worker, narwhal_document as doc
        from narwhal3d.model import NarwhalModel
        import resource
        model = NarwhalModel()
        geometry = bridge.make_box((0,0,0), (2,3,0), 4)
        kernel.register_master(geometry, ob.from_recipe({"kind": "box", "dx": 2, "dy": 3, "dz": 4}))
        geometry.SetUserString(kernel.DOCUMENT_FORM_KEY, 'exact')
        model.add_object(geometry, 'Exact', 0)
        with tempfile.TemporaryDirectory(prefix='exact-worker-test-') as directory:
            archive = Path(directory) / 'input.narwhal'
            doc.save_model(model, archive)
            root = Path(directory) / 'payload'
            native_document.unpack(archive, root)
            calls = []
            original = ob.tight_bbox
            def bounds(shape, **kwargs):
                calls.append(kwargs)
                return original(shape, **kwargs)
            with patch.object(sys, 'argv', ['worker', '--', str(root)]), \
                    patch.object(worker.document_admission, 'read_hints', return_value=()), \
                    patch.object(resource, 'setrlimit'), patch.object(ob, 'tight_bbox', bounds):
                worker.main()
            self.assertEqual(len(calls), 3)  # independent master, proxy, recipe
            self.assertTrue(all(call == {'parallel': True} for call in calls))
            # Exact validation runs in geometry_core's kernel: ITS pool is the bounded one.
            from narwhal3d import native_geometry
            with native_geometry._lock:
                threads = ob._native_distance_fn(native_geometry, "validation_threads")(0)
            self.assertEqual(threads, 2)


def run_tests(names=None):
    suite = (unittest.TestSuite(ExactBoundsTests(name) for name in names) if names else
             unittest.defaultTestLoader.loadTestsFromTestCase(ExactBoundsTests))
    return unittest.TextTestRunner(verbosity=2).run(suite)


def mutations():
    # The bound measurement itself is native (geometry_core tight_bbox_v1); its side,
    # distance and serial/parallel mutations are proven by the Rust tests.
    original_bbox = ob.tight_bbox
    source = inspect.getsource(original_bbox)
    assert 'parallel=parallel' in source
    exec(compile(source.replace('parallel=parallel', 'parallel=False'), '<dispatch-mutant>', 'exec'), ob.__dict__)
    try:
        assert not run_tests(['test_bbox_forwards_explicit_parallel_only']).wasSuccessful()
        print('MUTATION RED: missing bounds dispatch', flush=True)
    finally:
        ob.tight_bbox = original_bbox
    from narwhal3d import document_worker as worker
    original_main = worker.main
    source = inspect.getsource(original_main)
    assert 'parallel=True' in source
    exec(compile(source.replace('parallel=True', 'parallel=False'), '<worker-mutant>', 'exec'), worker.__dict__)
    try:
        assert not run_tests(['test_worker_full_checks_use_bounded_parallelism']).wasSuccessful()
        print('MUTATION RED: worker opt-in missing', flush=True)
    finally:
        worker.main = original_main
    assert run_tests().wasSuccessful()
    print('RESTORED GREEN', flush=True)


if __name__ == '__main__':
    if '--mutations' in sys.argv:
        mutations()
    elif '--profile' not in sys.argv and '--open-profile' not in sys.argv:
        if not run_tests().wasSuccessful():
            raise SystemExit(1)
    if '--open-profile' in sys.argv:
        profile_open(sys.argv[sys.argv.index('--open-profile') + 1])
    if '--profile' in sys.argv:
        profile_archive(sys.argv[sys.argv.index('--profile') + 1])
