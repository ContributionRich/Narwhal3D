#!/usr/bin/env python3
"""Unavoidable actual CPython/rhino3dm conduit qualification, no Python hash engine.
Native fixture generates large SDK objects; Rust checks exact legacy fingerprints.
Run with --library, --core, --checker absolute candidate paths. Never stages.
"""
import argparse
import ctypes
import importlib.util
import os
from pathlib import Path
import resource
import signal
import subprocess
import tempfile
import unittest
import rhino3dm as r3

parser = argparse.ArgumentParser()
parser.add_argument('--library', type=Path, required=True)
parser.add_argument('--core', type=Path, required=True)
parser.add_argument('--checker', type=Path, required=True)
parser.add_argument('--case')
args = parser.parse_args()
resource.setrlimit(resource.RLIMIT_AS, (8 * 1024**3, 8 * 1024**3))
spec = importlib.util.spec_from_file_location('_narwhal_document_observer', args.library)
observer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(observer)
core = ctypes.CDLL(str(args.core))
ABI = ctypes.CFUNCTYPE(ctypes.c_uint32)
HASH = ctypes.CFUNCTYPE(ctypes.c_int32, ctypes.c_size_t, ctypes.c_uint64,
                        ctypes.POINTER(ctypes.c_ubyte), ctypes.c_size_t)
BYTES = ctypes.CFUNCTYPE(ctypes.c_int32, ctypes.c_void_p, ctypes.c_uint64,
                         ctypes.POINTER(ctypes.c_ubyte), ctypes.c_size_t)
class Provider(ctypes.Structure):
    _fields_ = [('size', ctypes.c_uint32), ('version', ctypes.c_uint32),
                ('abi', ABI), ('file', HASH), ('bytes', BYTES)]
provider = Provider(ctypes.sizeof(Provider), 2, ABI(('narwhal_runtime_hash_abi', core)),
                    HASH(('narwhal_runtime_hash_file_v1', core)),
                    BYTES(('narwhal_runtime_hash_bytes_v1', core)))
new_capsule = ctypes.pythonapi.PyCapsule_New
new_capsule.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p]
new_capsule.restype = ctypes.py_object
# These globals pin the capsule name, struct, callbacks and CDLL for every call.
CAPSULE_NAME = b'narwhal.runtime_hash.v1'
capsule = new_capsule(ctypes.addressof(provider), CAPSULE_NAME, None)

class CompactHost(unittest.TestCase):
    def parity(self, model):
        compact = observer.observe_compact(model, capsule)
        legacy = observer.observe_reference(model)
        self.assertEqual(compact, observer.observe_compact(model, capsule))
        self.oracle(compact, legacy)
        return compact

    def oracle(self, compact, legacy):
        with tempfile.TemporaryDirectory(prefix='compact-oracle-') as directory:
            c, l = Path(directory)/'compact', Path(directory)/'legacy'
            c.write_bytes(compact); l.write_bytes(legacy)
            result = subprocess.run([str(args.checker), str(c), str(l)],
                                    capture_output=True, timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr.decode())

    def test_named_compact_refusal_is_preserved(self):
        model = r3.File3dm()
        attributes = r3.ObjectAttributes(); attributes.Name = 'x' * 4097
        model.Objects.AddPoint(r3.Point3d(1, 2, 3), attributes)
        with self.assertRaisesRegex(RuntimeError, '^observation name limit$'):
            observer.observe_compact(model, capsule)

    def test_actual_host_parity_and_unchanged(self):
        model = r3.File3dm()
        geometries = [r3.Point(r3.Point3d(1, 2, 3)),
            r3.Circle(3).ToNurbsCurve(), r3.Sphere(r3.Point3d(2,3,4),5).ToBrep(),
            r3.Brep.CreateFromSurface(r3.PlaneSurface(r3.Plane.WorldXY(),
                r3.Interval(0,5),r3.Interval(0,8))),
            r3.Extrusion.Create(r3.Circle(3).ToNurbsCurve(),7,True)]
        for i, geometry in enumerate(geometries):
            a = r3.ObjectAttributes(); a.Name = f'Exact 海 🐋 {i}'
            a.PlotWeight = .75; a.AddToGroup(i)
            key = model.Objects.Add(geometry, a)
            obj = model.Objects.FindId(key)
            obj.Geometry.SetUserString('.hidden', 'geometry data 🐋')
            obj.Attributes.SetUserString('.hidden', 'attribute data 🐋')
        raw = observer.raw_observe(model)
        exact = [(o.Geometry.Encode(), o.Attributes.Encode()) for o in model.Objects]
        before = self.parity(model)
        self.assertEqual(exact, [(o.Geometry.Encode(), o.Attributes.Encode()) for o in model.Objects])
        for obj in model.Objects:
            obj.Geometry.GetBoundingBox()
            if isinstance(obj.Geometry, r3.Brep): _ = obj.Geometry.IsSolid
        self.assertEqual(before, self.parity(model))
        self.assertEqual(raw, observer.raw_observe(model))
        obj = model.Objects[0]
        holder = r3.File3dm()
        a = observer.copy_attributes(model, str(obj.Attributes.Id), holder)
        g = obj.Geometry.Duplicate()
        model.Objects.Delete(obj.Attributes.Id); model.Objects.Add(g, a)
        # Membership order changed; parity still proves userdata normalization.
        self.parity(model)

    def test_sdk_backpatch_exact(self):
        for tail in (0, 1):
            c, l, serialized, writes, operations = observer.compact_fixture(capsule, 10000, 1, tail, tail)
            self.oracle(c, l)
            self.assertGreater(writes, serialized)  # real backpatch/canonicalization traffic
            self.assertLess(operations, 16 * 1024**2)
            crc, legacy, *_ = observer.compact_fixture(capsule, 10000, 1, tail, tail, 10)
            self.assertEqual(c, crc, 'real CRC-enabled spool must canonicalize identically')
            self.oracle(crc, legacy)

    def test_large_object_batch_and_tails(self):
        base, _, serialized, writes, operations = observer.compact_fixture(capsule, 750000, 8)
        self.assertGreater(serialized, 128 * 1024**2)
        self.assertLess(len(base), 4096)
        self.assertLess(writes, 8 * 1024**3)
        self.assertLess(operations, 16 * 1024**2)
        g, *_ = observer.compact_fixture(capsule, 750000, 8, 1, 0)
        a, *_ = observer.compact_fixture(capsule, 750000, 8, 0, 1)
        self.assertNotEqual(base, g)
        self.assertNotEqual(base, a)
        self.assertNotEqual(g, a)
        print('large fixture serialized/writes/operations:', serialized, writes, operations,
              'peak RSS KiB:', resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)

    def test_digest_deadline_is_per_field(self):
        """NWOBS02: each digested field gets its own deadline. On the test clock three
        fields each 'take' 40 s under a 60 s deadline: per field they pass; one window
        for the whole observation would expire during the third."""
        self.assertEqual(observer.digest_deadline_fixture(capsule, 3, 60000, 40000), 3)
        # A single field longer than its deadline still expires.
        with self.assertRaisesRegex(RuntimeError, 'deadline'):
            observer.digest_deadline_fixture(capsule, 2, 60000, 61000)

    def test_failures_cleanup_no_publication(self):
        initial = len(os.listdir('/proc/self/fd'))
        for failure in range(1, 9):
            for _ in range(3):
                with self.assertRaisesRegex(RuntimeError, {
                    1: 'disk.*limit', 2: 'deadline', 3: 'write traffic limit',
                    4: 'operation limit', 5: 'duplication limit',
                    6: 'serialized total limit', 7: 'output limit',
                    8: 'seek boundaries refused'}[failure]):
                    observer.compact_fixture(capsule, 1000, 2, 0, 0, failure)
                self.assertEqual(initial, len(os.listdir('/proc/self/fd')))
        self.assertEqual(list(Path('/tmp').glob('narwhal-witness-*')), [])
        self.oracle(*observer.compact_fixture(capsule, 1000, 1)[:2])

    def test_cancellation_and_loader_contract(self):
        model = r3.File3dm(); model.Objects.AddPoint(1,2,3)
        with self.assertRaises((ValueError, RuntimeError)):
            observer.observe_compact(model, object())
        provider.version = 1      # the file-only table predates the in-memory form
        try:
            with self.assertRaisesRegex(RuntimeError, 'ABI mismatch'):
                observer.observe_compact(model, capsule)
        finally: provider.version = 2
        def cancel(*_): raise KeyboardInterrupt('compact cancellation')
        old = signal.signal(signal.SIGALRM, cancel)
        initial = len(os.listdir('/proc/self/fd'))
        try:
            signal.setitimer(signal.ITIMER_REAL, .03)
            with self.assertRaises(KeyboardInterrupt):
                observer.compact_fixture(capsule, 750000, 8)
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, old)
        self.assertEqual(initial, len(os.listdir('/proc/self/fd')))
        with self.assertRaises(KeyboardInterrupt):
            observer.compact_fixture(capsule, 10000, 2, 0, 0, 9)
        self.assertEqual(initial, len(os.listdir('/proc/self/fd')))
        # Fail only on row two: row one's local output must never escape.
        # Small rows hash in memory (`bytes`), larger ones from the spool (`file`).
        native_hash = HASH(('narwhal_runtime_hash_file_v1', core))
        native_bytes = BYTES(('narwhal_runtime_hash_bytes_v1', core))
        calls = []
        @HASH
        def fail_second(fd, size, output, capacity):
            calls.append(size)
            return 4 if len(calls) == 2 else native_hash(fd, size, output, capacity)
        @BYTES
        def fail_second_bytes(data, size, output, capacity):
            calls.append(size)
            return 4 if len(calls) == 2 else native_bytes(data, size, output, capacity)
        provider.file = fail_second
        provider.bytes = fail_second_bytes
        # libffi may lazily open a closure-backing fd; baseline after callback
        # construction so only producer-owned descriptors are being tested.
        callback_baseline = len(os.listdir('/proc/self/fd'))
        try:
            with self.assertRaisesRegex(RuntimeError, 'runtime hash failed'):
                observer.compact_fixture(capsule, 1000, 2)
            self.assertEqual(len(calls), 2)
        finally: provider.file, provider.bytes = native_hash, native_bytes
        self.assertEqual(callback_baseline, len(os.listdir('/proc/self/fd')))
        self.parity(model)

suite = unittest.defaultTestLoader.loadTestsFromTestCase(CompactHost)
if args.case:
    suite = unittest.TestSuite([CompactHost(args.case)])
result = unittest.TextTestRunner(verbosity=2).run(suite)
raise SystemExit(not result.wasSuccessful())
