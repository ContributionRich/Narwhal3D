#!/usr/bin/env python3
"""Actual SDK/model compact routing qualification. Python only exercises host APIs.

The native model_fixture.cpp produces large geometry; Rust remains the witness
and registry authority. Requires explicit candidate paths, never installs them.
"""
from __future__ import annotations
import argparse
import ctypes
import gc
import importlib.util
import json
import os
from pathlib import Path
import resource
import signal
import subprocess
import sys
import tempfile
import unittest
import weakref
from unittest.mock import patch

parser = argparse.ArgumentParser()
parser.add_argument('--library', type=Path, required=True)
parser.add_argument('--core', type=Path, required=True)
parser.add_argument('--fixture', type=Path, required=True)
parser.add_argument('--bounds-checker', type=Path, required=True)
parser.add_argument('--case')
parser.add_argument('--mutation', choices=('legacy-route', 'omit-core-admission', 'omit-restore-recovery'))
args = parser.parse_args(sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else None)
resource.setrlimit(resource.RLIMIT_AS, (8 * 1024**3, 8 * 1024**3))
os.environ['NARWHAL_APPLICATION_CORE'] = str(args.core)
os.environ['NARWHAL_COMPACT_OBSERVER'] = '1'
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_document_registry_baseline import model, r3
api = model._registry_api().observer_api
ROOT = Path(__file__).resolve().parents[1]
if args.mutation:
    target = model._registry_api() if args.mutation == 'omit-restore-recovery' else api
    source = Path(target.__file__).read_text()
    old, new = {
        'omit-restore-recovery': ('                if compact:\n', '                if False:\n'),
        'legacy-route': ('        if provider is not None:\n', '        if False:\n'),
        'omit-core-admission': ("if proof.get('core_sha256') != core or not (", 'if not ('),
    }[args.mutation]
    assert source.count(old) == 1
    # Isolated process/module only: never replace source, installed binary or owner state.
    exec(compile(source.replace(old, new), target.__file__, 'exec'), target.__dict__)


def evidence():
    digest = api._sha(args.library)
    return dict(upstream_sdist_sha256=api._SDIST,
        host=dict(version=r3.__version__, cache_tag=sys.implementation.cache_tag,
                  soabi=api.sysconfig.get_config_var('SOABI'), sha256=api._selected_hosts(api._platform_tag())[api._platform_tag()]),
        entries=[dict(label='control', status='GREEN', sha256=digest,
                      native_abi_sha256=api._sha(args.library.with_name('libnarwhal_document_observer.so')))],
        compact=dict(version=1, resource_contract='explicit-opt-in-cooperative-sdk-v1',
                     observer_sha256=digest,
                     native_abi_sha256=api._sha(args.library.with_name('libnarwhal_document_observer.so')), core_sha256=api._sha(args.core),
                     sources={path: api._sha(ROOT / path) for path in api.compact_sources(ROOT)}))


class CompactIntegration(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='nw-compact-integration-')
        self.addCleanup(self.temp.cleanup)
        self.receipt = Path(self.temp.name) / 'build.json'
        self.record = evidence()
        self.receipt.write_text(json.dumps(self.record))
        self.observer = api.load_candidate(args.library, self.receipt)
        def load():
            self.observer = api.load_candidate(args.library, self.receipt)
            return self.observer
        self.enterContext(patch.object(api, 'load_observer', side_effect=load))

    def owner(self):
        m = model.NarwhalModel()
        self.addCleanup(m._object_registry.close)
        return m

    def test_compact_route_and_pinned_lifetime(self):
        m = self.owner()
        observer = self.observer
        core = m._object_registry.native._library
        provider = self.observer._compact_provider
        self.assertIs(provider.library, core)
        self.assertEqual(provider.table.size, ctypes.sizeof(provider.table))
        self.assertEqual(provider.table.version, 2)
        self.assertEqual(provider.table.abi(), 1)
        self.assertFalse(self.observer.compact_status()['hard_resource_isolation'])
        m.add_object(r3.Circle(3).ToNurbsCurve(), 'exact')
        for _ in range(12):
            gc.collect()
            self.assertEqual(self.observer.observe(m.file)[:8], b'NWWIT01\0')
        before = m.snapshot()
        m.add_object(r3.Point(r3.Point3d(1,2,3)), 'new')
        after = m.snapshot()
        m.restore(before)
        self.assertEqual(m.object_count(), 1)
        m.restore(after)
        self.assertEqual(m.object_count(), 2)
        m._object_registry.close()
        # Even after closing the registry the observer independently pins its core.
        reference = weakref.ref(core)
        del core, m
        gc.collect()
        self.assertIsNotNone(reference())
        self.assertEqual(observer.observe(r3.File3dm())[:8], b'NWWIT01\0')

    def test_opt_in_and_bad_source_contract(self):
        core = ctypes.CDLL(str(args.core))
        with patch.dict(os.environ, {'NARWHAL_COMPACT_OBSERVER': '0'}):
            self.observer.bind_core(core)
            self.assertFalse(self.observer.compact_status()['available'])
            # The legacy route binds the same pinned hash for NWOBS02 digest fields.
            self.assertTrue(self.observer.digest_status()['available'])
            self.assertEqual(self.observer.observe(r3.File3dm())[:8], b'NWOBS02\0')
        self.observer._evidence['compact']['core_sha256'] = '0' * 64
        with self.assertRaisesRegex(api.ObservationUnavailable, 'source-qualified'):
            self.observer.bind_core(core)
        self.assertIsNone(self.observer._compact_provider)

    def test_platform_and_replaced_mapped_core_refuse(self):
        import shutil
        path = Path(self.temp.name) / 'core.so'
        shutil.copyfile(args.core, path)
        library = ctypes.CDLL(str(path))
        with patch.object(api, '_platform_tag', return_value='windows-x86_64'):
            with self.assertRaisesRegex(api.ObservationUnavailable, 'NOT_QUALIFIED'):
                self.observer.bind_core(library)
        replacement = path.with_suffix('.new')
        shutil.copyfile(args.core, replacement)
        replacement.replace(path)
        with self.assertRaisesRegex(api.ObservationUnavailable, 'mapped qualified file'):
            self.observer.bind_core(library)
        self.assertIsNone(self.observer._compact_provider)

    def test_no_fallback_or_partial_snapshot_on_failure(self):
        m = self.owner()
        oid = m.add_object(r3.Point(r3.Point3d(1,0,0)), 'before')[0]
        before = m.snapshot()
        revision = m.object_registry_revision()['revision']
        with patch.object(self.observer._module, 'observe_compact', side_effect=RuntimeError('compact failed')):
            with patch.object(self.observer, '_observe', side_effect=AssertionError('legacy fallback')):
                with self.assertRaisesRegex(RuntimeError, 'compact failed'):
                    m.snapshot()
        self.assertEqual(m.object_registry_revision()['revision'], revision)
        self.assertFalse(m._object_registry.native.info()['pending'])
        self.assertIs(m.snapshot().by_id[oid], before.by_id[oid])

    def test_failed_final_restore_scan_recovers_pre_edit_document(self):
        m = self.owner()
        first = m.add_object(r3.Point(r3.Point3d(1,0,0)), 'first')[0]
        before = m.snapshot()
        m.replace_geometry(first, r3.Point(r3.Point3d(8,0,0)))
        second = m.add_object(r3.Point(r3.Point3d(9,0,0)), 'second')[0]
        current = m.snapshot()
        original = self.observer._module.observe_compact
        applied = []
        def fail_confirm(file, capsule):
            registry = m._object_registry
            first_object = file.Objects.FindId(first)
            second_missing = file.Objects.FindId(second) is None
            # Snapshot scans precede restore. Fail only after the actual target
            # geometry and membership are applied inside the restore transaction.
            if (file is m.file and registry.suspended and first_object is not None
                    and first_object.Geometry.Location.X == 1 and second_missing):
                applied.append((registry.native.info()['pending'],
                                first_object.Geometry.Location.X, second_missing))
                raise RuntimeError('final compact scan failed')
            return original(file, capsule)
        with patch.object(self.observer._module, 'observe_compact', fail_confirm):
            with self.assertRaisesRegex(RuntimeError, 'final compact scan failed'):
                m.restore(before)
        self.assertEqual(applied, [(True, 1, True)])
        self.assertEqual(m.file.Objects.FindId(first).Geometry.Location.X, 8)
        self.assertIsNotNone(m.file.Objects.FindId(second))
        self.assertEqual(current.by_id[first]['geometry'].Location.X, 8)
        self.assertFalse(m._object_registry.native.info()['pending'])
        self.assertFalse(m.object_registry_revision()['authoritative'])
        rebuilt = m.rebuild_object_registry()
        self.assertEqual(set(rebuilt.by_id), {first, second})
        self.assertEqual(rebuilt.by_id[first]['geometry'].Location.X, 8)

    def test_real_provider_failure_repeated_and_abi_refusal(self):
        m = self.owner()
        m.add_object(r3.Point(r3.Point3d(1,0,0)), 'first')
        m.add_object(r3.Point(r3.Point3d(2,0,0)), 'second')
        before = m.snapshot()
        provider = self.observer._compact_provider
        # Small rows hash in memory, so the failure is injected on the `bytes` entry.
        function = type(provider.table.bytes)(('narwhal_runtime_hash_bytes_v1', provider.library))
        calls = [0]
        @type(function)
        def fail_second(*fields):
            calls[0] += 1
            return -1 if calls[0] % 2 == 0 else function(*fields)
        provider.table.bytes = fail_second
        # libffi can lazily allocate its own backing fd; warm before baseline.
        with self.assertRaisesRegex(RuntimeError, 'hash failed'):
            m.snapshot()
        count = len(list(Path('/proc/self/fd').iterdir()))
        try:
            for _ in range(8):
                with self.assertRaisesRegex(RuntimeError, 'hash failed'):
                    m.snapshot()
                self.assertFalse(m._object_registry.native.info()['pending'])
                self.assertEqual(len(list(Path('/proc/self/fd').iterdir())), count)
            provider.table.version = 1
            with self.assertRaisesRegex(RuntimeError, 'ABI mismatch'):
                m.snapshot()
        finally:
            provider.table.version = 2
            provider.table.bytes = function
        self.assertEqual(len(m.snapshot()), len(before))

    def test_capsule_table_survives_observer_retirement_during_hash(self):
        m = self.owner()
        m.add_object(r3.Point(r3.Point3d(1,0,0)), 'lifetime')
        provider = self.observer._compact_provider
        reference = weakref.ref(provider)
        function = type(provider.table.bytes)(('narwhal_runtime_hash_bytes_v1', provider.library))
        observed = []
        @type(function)
        def retire(*fields):
            self.observer._compact_provider = None
            gc.collect()
            observed.append(reference() is not None)
            return function(*fields)
        provider.table.bytes = retire
        del provider
        data = self.observer.observe(m.file)
        self.assertEqual(data[:8], b'NWWIT01\0')
        self.assertEqual(observed, [True])
        gc.collect()
        self.assertIsNone(reference())
        with self.assertRaisesRegex(api.ObservationUnavailable, 'not admitted'):
            self.observer.observe(m.file)

    def test_second_scan_rejects_missed_write(self):
        m = self.owner()
        oid = m.add_object(r3.Point(r3.Point3d(1,0,0)), 'before')[0]
        before = m.snapshot()
        build = m._snapshot_document
        def missed(entries, names):
            out = build(entries, names)
            model._SUSPEND[0] += 1
            try:
                m.file.Objects.FindId(oid).Attributes.PlotWeight = 7.5
            finally:
                model._SUSPEND[0] -= 1
            return out
        with patch.object(m, '_snapshot_document', missed):
            with self.assertRaises(model._registry_api().native.RegistryError):
                m.snapshot()
        self.assertFalse(m._object_registry.native.info()['pending'])
        self.assertNotEqual(before.by_id[oid]['_attributes'].PlotWeight, 7.5)

    def test_large_real_model_undo_edit_and_cancel(self):
        self.assertGreater(args.fixture.stat().st_size, 128 * 1024**2)
        m = self.owner()
        m.file = r3.File3dm.Read(str(args.fixture))
        ids = [str(o.Attributes.Id) for o in m.file.Objects]
        self.assertEqual(len(ids), 8)
        # Native producer receipt/oracle measures each 750000-point archive >16MiB.
        self.assertEqual(m.file.Objects.FindId(ids[0]).Geometry.Count, 750000)
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as occt
        shape = occt.from_recipe({"kind": "cylinder", "radius": 2, "height": 5})
        proxy = bridge.occt_backed(shape, {'kind': 'cylinder', 'radius': 2, 'height': 5})
        master_id = m.add_object(proxy, 'analytic master')[0]
        observation = Path(self.temp.name) / 'actual-model.witness'
        observation.write_bytes(self.observer.observe(m.file))
        result = subprocess.run([str(args.bounds_checker), str(observation)],
                                capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        print(result.stdout, flush=True)
        from narwhal3d import undo, state
        self.enterContext(patch.object(state.app_state, 'model', m))
        model.claim_bindings(m)
        self.assertIsNotNone(kernel.object_master_handle(master_id))
        # One real Undo step around the edit: the native history captures the exact
        # masters with the payload, and Undo/Redo restore through that capture only.
        stack = undo.UndoStack()
        stack.begin('Edit tail')
        before = m.snapshot()
        stack.capture(before)
        self.assertIs(kernel.master_of(before.by_id[master_id]['geometry']), shape)
        obj = m.file.Objects.FindId(ids[-1])
        obj.Attributes.SetUserString('tail', 'changed')
        moved = obj.Geometry.Duplicate()
        moved.Translate(r3.Vector3d(1, 0, 0))
        self.assertTrue(m.replace_geometry(ids[-1], moved))
        stack.end()
        after = m.snapshot()
        self.assertIs(before.by_id[ids[0]], after.by_id[ids[0]])
        self.assertIsNot(before.by_id[ids[-1]], after.by_id[ids[-1]])
        self.assertEqual(stack.undo(m.snapshot(), restore=m.restore).name, 'Edit tail')  # back to `before`
        self.assertEqual(m.file.Objects.FindId(ids[-1]).Attributes.GetUserString('tail'), 'original')
        self.assertEqual(m.file.Objects.FindId(ids[-1]).Geometry.PointAt(0).X, 0)
        self.assertEqual(stack.redo(m.snapshot(), restore=m.restore).name, 'Edit tail')  # forward to `after`
        self.assertEqual(m.file.Objects.FindId(ids[-1]).Attributes.GetUserString('tail'), 'changed')
        self.assertEqual(m.file.Objects.FindId(ids[-1]).Geometry.PointAt(0).X, 1)
        build = m._snapshot_document
        original_x = m.file.Objects.FindId(ids[-1]).Geometry.PointAt(749999).X
        def missed_large(entries, names):
            out = build(entries, names)
            model._SUSPEND[0] += 1
            try:
                m.file.Objects.FindId(ids[-1]).Geometry.Transform(r3.Transform.Translation(2, 0, 0))
            finally:
                model._SUSPEND[0] -= 1
            return out
        with patch.object(m, '_snapshot_document', missed_large):
            with self.assertRaises(model._registry_api().native.RegistryError):
                m.snapshot()
        self.assertEqual(m.file.Objects.FindId(ids[-1]).Geometry.PointAt(749999).X, original_x + 2)
        self.assertFalse(m._object_registry.native.info()['pending'])
        registry = m._object_registry
        store = kernel.master_store()
        bound = kernel.object_master_handle(master_id)
        self.assertIsNotNone(bound)
        master = kernel.master_of(m.file.Objects.FindId(master_id).Geometry)
        base = m._base
        outer_scope = kernel.master_rollback()
        self.addCleanup(outer_scope.release)
        scopes = store.open_rollbacks()
        exact = kernel.master_store_entry(m.file.Objects.FindId(master_id).Geometry)
        history = (stack.undo_names(), stack.redo_names())

        def still_invalid():
            self.assertFalse(registry.native.info()['pending'])
            self.assertFalse(registry.native.info()['authoritative'])
            with self.assertRaisesRegex(model._registry_api().native.RegistryError, 'authority_invalid'):
                m.snapshot()
            with self.assertRaisesRegex(model._registry_api().native.RegistryError, 'authority_invalid'):
                model.claim_bindings(m)
            self.assertEqual(kernel.object_master_handle(master_id), bound)
            self.assertIs(kernel.master_of(m.file.Objects.FindId(master_id).Geometry), master)
            self.assertIs(m._base, base)
            self.assertEqual(store.open_rollbacks(), scopes)
            self.assertEqual(kernel.master_store_entry(m.file.Objects.FindId(master_id).Geometry), exact)
            self.assertEqual((stack.undo_names(), stack.redo_names()), history)

        still_invalid()
        for failure in (RuntimeError('rebuild construction failed'), KeyboardInterrupt()):
            with patch.object(m, '_snapshot_document', side_effect=failure):
                with self.assertRaises(type(failure)):
                    m.rebuild_object_registry()
            still_invalid()

        def changed_during_rebuild(entries, names):
            out = build(entries, names)
            model._SUSPEND[0] += 1
            try:
                m.file.Objects.FindId(ids[-1]).Geometry.Transform(r3.Transform.Translation(3, 0, 0))
                m.file.Objects.FindId(ids[-1]).Attributes.PlotWeight = 9.25
            finally:
                model._SUSPEND[0] -= 1
            return out
        with patch.object(m, '_snapshot_document', changed_during_rebuild):
            with self.assertRaises(model._registry_api().native.RegistryError):
                m.rebuild_object_registry()
        still_invalid()

        # Real SDK NWIDX02 with a forged master key, then an empty index: neither
        # may grant authority or silently release the exact current-document binding.
        index = registry.observer.index
        key = kernel.master_key_of(m.file.Objects.FindId(master_id).Geometry).encode()
        for corrupt in (lambda data: data.replace(key, b'x' * len(key)),
                        lambda data: b'NWIDX02\0' + bytes(4)):
            with patch.object(registry.observer, 'index', side_effect=lambda file: corrupt(index(file))):
                with self.assertRaisesRegex(model._registry_api().native.RegistryError, 'snapshot_master_index_mismatch'):
                    m.rebuild_object_registry()
            still_invalid()

        def mismatched_reference(entries, names):
            out = build(entries, names)
            out.by_id[master_id] = dict(out.by_id[master_id], geometry=r3.Point(r3.Point3d(0, 0, 0)))
            return out
        with patch.object(m, '_snapshot_document', mismatched_reference):
            with self.assertRaisesRegex(model._registry_api().native.RegistryError, 'snapshot_master_reference_mismatch'):
                m.rebuild_object_registry()
        still_invalid()

        publish = m._publish_snapshot_masters
        def canceled_after_publication(data):
            publish(data)
            # Exercise real partial binding side effects before cancellation.
            hand = kernel._load_application_core().narwhal_master_store_binding_owner_v1
            hand.argtypes, hand.restype = [ctypes.c_uint64], ctypes.c_int32
            self.assertEqual(hand(0), 0)
            raise KeyboardInterrupt()
        with patch.object(m, '_publish_snapshot_masters', canceled_after_publication):
            with self.assertRaises(KeyboardInterrupt):
                m.rebuild_object_registry()
        still_invalid()
        recovered = m.rebuild_object_registry()
        self.assertTrue(registry.native.info()['authoritative'])
        self.assertEqual(set(recovered.by_id), set(ids) | {master_id})
        self.assertEqual(kernel.object_master_handle(master_id), bound)
        self.assertIs(kernel.master_of(m.file.Objects.FindId(master_id).Geometry), master)
        self.assertEqual((stack.undo_names(), stack.redo_names()), history)
        self.assertEqual(store.open_rollbacks(), scopes)
        self.assertEqual(m.file.Objects.FindId(ids[-1]).Geometry.PointAt(749999).X, original_x + 5)
        self.assertEqual(m.file.Objects.FindId(ids[-1]).Attributes.PlotWeight, 9.25)
        outer_scope.release()
        self.assertEqual(store.open_rollbacks(), scopes - 1)
        old = signal.signal(signal.SIGALRM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt()))
        try:
            signal.setitimer(signal.ITIMER_REAL, .01)
            with self.assertRaises(KeyboardInterrupt):
                m.snapshot()
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, old)
        self.assertFalse(m._object_registry.native.info()['pending'])
        final = m.snapshot()
        self.assertEqual(len(final), 9)
        restored_master = kernel.master_of(m.file.Objects.FindId(master_id).Geometry)
        self.assertIsNotNone(restored_master)
        self.assertTrue(occt.is_airtight(restored_master))
        self.assertAlmostEqual(occt.volume(restored_master), occt.volume(shape), places=10)
        self.assertIsNotNone(kernel.master_of(before.by_id[master_id]['geometry']))


if __name__ == '__main__':
    suite = (unittest.defaultTestLoader.loadTestsFromName(args.case, CompactIntegration)
             if args.case else unittest.defaultTestLoader.loadTestsFromTestCase(CompactIntegration))
    sys.exit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())
