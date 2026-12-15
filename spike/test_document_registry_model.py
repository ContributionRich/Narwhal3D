#!/usr/bin/env python3
"""Live NarwhalModel registry consumers, immutable payloads and failure admission."""
from __future__ import annotations

import io
import struct
import sys
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch

from test_document_registry_baseline import model, r3


class ModelRegistryTests(unittest.TestCase):
    def setUp(self):
        self.m = model.NarwhalModel()
        self.addCleanup(self.m._object_registry.close)

    def add(self, name='same'):
        return self.m.add_object(r3.Point(r3.Point3d(1, 0, 0)), name)[0]

    def test_current_index_and_dirty_journal_are_native(self):
        oid = self.add()
        self.assertNotIsInstance(self.m._blender_names, dict)
        self.assertNotIn('_dirty', self.m.__dict__)
        self.assertIn(oid, self.m._dirty)
        self.m._dirty.clear()
        self.assertIn(oid, self.m._dirty, 'diagnostic copy must not become writable authority')
        binding = self.m._object_registry
        with patch.object(binding.native, 'find_name', wraps=binding.native.find_name) as lookup:
            self.assertEqual(self.m.object_id_by_name('SAME'), oid)
            lookup.assert_called_once_with('SAME')
        self.m.snapshot()
        self.assertEqual(self.m._dirty, {})
        self.assertTrue(self.m.object_registry_revision()['authoritative'])

    def test_count_and_display_hot_reads_do_not_scan_or_serialize_document(self):
        oid = self.add()
        self.m.register_blender_object(oid, 'Display')
        self.m.snapshot()
        observer = self.m._object_registry.observer
        with patch.object(observer, '_observe', side_effect=AssertionError('full geometry scan')):
            with patch.object(observer, '_index', side_effect=AssertionError('full index scan')):
                for _ in range(20):
                    self.assertEqual(self.m.object_count(), 1)
                    self.assertEqual(self.m.blender_name_for(oid), 'Display')
        self.assertIsNone(self.m.blender_name_for('not a UUID'))

    def test_snapshot_serializes_the_document_exactly_twice(self):
        """BH-0023: an Undo snapshot is the initial observation plus the late-write
        check; the registry check after the master claim reuses the latter."""
        self.add()
        self.m.snapshot()
        self.m.replace_geometry(self.add('second'), r3.Point(r3.Point3d(3, 0, 0)))
        observer = self.m._object_registry.observer
        with patch.object(observer, '_observe', wraps=observer._observe) as scans:
            self.m.snapshot()
        self.assertEqual(scans.call_count, 2, 'one capture plus one late-write check')

    def test_unicode_lookup_keeps_host_lowercase_semantics(self):
        names = ['ΟΣ', 'Straße', 'İ', '海🐋', 'Ångström']
        ids = [self.add(name) for name in names]
        for query in names + ['ος', 'οσ', 'STRASSE', 'i\u0307', 'ångström', 'missing']:
            expected = next((oid for oid, name in zip(ids, names) if name.lower() == query.lower()), None)
            self.assertEqual(self.m.object_id_by_name(query), expected, query)

    def test_full_attributes_survive_snapshot_restore(self):
        group = r3.Group()
        group.Name = 'Fixture'
        index = len(self.m.file.Groups)
        self.m.file.Groups.Add(group)
        oid = self.add()
        attrs = self.m.file.Objects.FindId(oid).Attributes
        attrs.AddToGroup(index)
        attrs.PlotWeight = 0.875
        attrs.PlotWeightSource = r3.ObjectPlotWeightSource.PlotWeightFromObject
        attrs.CastsShadows = False
        attrs.SetUserString('.hidden', 'exact value')
        before = self.m.snapshot()
        attrs.PlotWeight = 4.0
        attrs.CastsShadows = True
        attrs.SetUserString('.hidden', 'changed')
        self.m.snapshot()
        self.assertEqual(before.by_id[oid]['_attributes'].PlotWeight, 0.875,
                         'snapshot attributes must not alias live attributes')
        self.m.restore(before)
        restored = self.m.file.Objects.FindId(oid).Attributes
        self.assertEqual(restored.PlotWeight, 0.875)
        self.assertFalse(restored.CastsShadows)
        self.assertEqual(restored.GetUserString('.hidden'), 'exact value')
        self.assertEqual(list(restored.GetGroupList2()), [index])
        self.assertEqual(before.by_id[oid]['_attributes'].PlotWeight, 0.875)

    def test_noop_snapshot_reuses_native_payload_and_revision(self):
        oid = self.add()
        first = self.m.snapshot()
        revision = self.m.object_registry_revision()['revision']
        self.m.file.Objects.FindId(oid).Attributes.Name = 'same'
        second = self.m.snapshot()
        self.assertIs(first.by_id[oid], second.by_id[oid])
        self.assertEqual(self.m.object_registry_revision()['revision'], revision)

    def test_document_larger_than_the_state_bound_keeps_exact_undo(self):
        # Actual rhino3dm integration needs Python host glue. Synthetic curves exceed
        # the unchanged 64 MiB retained-state bound, not the observation input bound.
        ids = []
        for n in range(72):
            points = [r3.Point3d(float(i), float(n), float((i * 7 + n) % 13)) for i in range(32768)]
            curve = r3.NurbsCurve.Create(False, 3, points)
            ids.append(self.m.add_object(curve, f'big{n}')[0])
        data = self.m._object_registry.observer.observe(self.m.file)
        if data[:8] == b'NWWIT01\0':
            # Compact (Linux default) carries each row's serialized lengths and digest, not
            # the bytes: measure the same serialized document size from those lengths.
            count, = struct.unpack_from('<I', data, 16)
            offset, observed = 20, 0
            for _ in range(count):
                offset += 36
                length, = struct.unpack_from('<I', data, offset)
                offset += 4 + length
                geometry, attributes = struct.unpack_from('<QQ', data, offset)
                observed += geometry + attributes
                offset += 48
        else:
            observed = len(data)
        self.assertGreater(observed, 64 * 1024 * 1024, 'the fixture must exceed the state bound')
        before = self.m.snapshot()
        target = self.m.file.Objects.FindId(ids[40])
        original = target.Geometry.Points[0].X
        moved = target.Geometry.Duplicate()
        moved.Translate(r3.Vector3d(1.0, 0.0, 0.0))
        self.m.replace_geometry(ids[40], moved)
        after = self.m.snapshot()
        self.assertIs(before.by_id[ids[0]], after.by_id[ids[0]], 'unchanged payloads stay shared')
        self.assertIsNot(before.by_id[ids[40]], after.by_id[ids[40]])
        self.m.restore(before)
        self.assertEqual(self.m.file.Objects.FindId(ids[40]).Geometry.Points[0].X, original)
        self.m.restore(after)
        self.assertEqual(self.m.file.Objects.FindId(ids[40]).Geometry.Points[0].X, original + 1.0)
        self.assertTrue(self.m.object_registry_revision()['authoritative'])

    def test_payload_copy_failure_does_not_publish_native_snapshot(self):
        self.add()
        self.m.snapshot()
        self.add('next')
        native = self.m._object_registry.native
        with patch.object(self.m, '_entry', side_effect=RuntimeError('copy failed')):
            with self.assertRaisesRegex(RuntimeError, 'copy failed'):
                self.m.snapshot()
        self.assertFalse(native.info()['pending'])
        self.assertEqual(len(self.m.snapshot()), 2)

    def test_file_adoption_failure_preserves_old_owner_and_document(self):
        oid = self.add()
        before = self.m.snapshot()
        old_file = self.m.file
        old_owner = self.m._object_registry.native
        with patch.object(model._metadata_api(), 'adopt', side_effect=RuntimeError('adoption failed')):
            with self.assertRaisesRegex(RuntimeError, 'adoption failed'):
                self.m.file = r3.File3dm()
        self.assertIs(self.m.file, old_file)
        self.assertIs(self.m._object_registry.native, old_owner)
        self.assertEqual(self.m.object_count(), 1)
        self.m.restore(before)
        self.assertEqual(self.m.file.Objects.FindId(oid).Geometry.Location.X, 1)

    def test_private_backing_swap_observes_the_new_file(self):
        oid = self.add()
        before = self.m.snapshot()
        old_file = self.m.file
        self.m._round_trip()
        self.assertIsNot(self.m.file, old_file)
        self.m.file.Objects.FindId(oid).Attributes.Name = 'new backing'
        after = self.m.snapshot()
        self.assertEqual(after.by_id[oid]['attrs']['Name'], 'new backing')
        self.assertEqual(before.by_id[oid]['attrs']['Name'], 'same')

    def test_snapshot_second_observation_rejects_late_callback_write(self):
        oid = self.add('callback')
        for field in ('geometry','attributes'):
            before = self.m.snapshot()
            build = self.m._snapshot_document
            def callback(entries, names):
                out = build(entries,names)
                # Explicit unmediated write: marks/UUID/count stay unchanged.
                model._SUSPEND[0] += 1
                try:
                    obj = self.m.file.Objects.FindId(oid)
                    if field=='geometry':
                        obj.Geometry.Transform(r3.Transform.Translation(5,0,0))
                    else:
                        obj.Attributes.PlotWeight=4.5
                finally:
                    model._SUSPEND[0] -= 1
                return out
            ticket_type = model._registry_api().native.Ticket
            native_commit = ticket_type.commit_observed
            committed = []
            def confirm(ticket, observation):
                committed.append(False)
                reply = native_commit(ticket, observation)
                committed[-1] = True
                return reply
            with patch.object(ticket_type, 'commit_observed', confirm):
                with patch.object(self.m,'_snapshot_document',callback):
                    with self.assertRaises(model._registry_api().native.RegistryError):
                        self.m.snapshot()
            self.assertEqual(committed, [False], 'callback edit must fail before native publication')
            obj = self.m.file.Objects.FindId(oid)
            if field=='geometry':
                self.assertEqual(obj.Geometry.Location.X,6.,'failed capture preserves callback edit')
                self.assertEqual(before.by_id[oid]['geometry'].Location.X,1.,'prior payload stays immutable')
            else:
                self.assertEqual(obj.Attributes.PlotWeight,4.5,'failed capture preserves callback attributes')
                self.assertNotEqual(before.by_id[oid]['_attributes'].PlotWeight,4.5,'prior attributes stay immutable')
            rebuilt = self.m.rebuild_object_registry()
            self.assertEqual(rebuilt.by_id[oid]['geometry'].Location.X,6.,'rebuild retains actual live value')

    def test_payload_callback_metadata_is_captured_fresh_not_shared_from_old_snapshot(self):
        oid = self.add('metadata callback')
        material = r3.Material();material.Name='callback material'
        index = self.m.file.Materials.Add(material)
        self.m.snapshot()
        self.m.replace_geometry(oid,r3.Point(r3.Point3d(2,0,0)))
        entry = self.m._entry
        def callback(obj,names):
            value = entry(obj,names)
            self.m.set_document_user_text('callback','retained')
            model._SUSPEND[0] += 1
            try:
                self.m.file.Materials[index].DiffuseColor=(30,60,90,255)
                self.m.file.Layers[0].Color=(90,60,30,255)
            finally:
                model._SUSPEND[0] -= 1
            return value
        with patch.object(self.m,'_entry',callback):
            captured = self.m.snapshot()
        self.m.set_document_user_text('callback','later')
        self.m.file.Materials[index].DiffuseColor=(1,2,3,255)
        self.m.file.Layers[0].Color=(3,2,1,255)
        self.m.restore(captured)
        self.assertEqual(self.m.document_user_text('callback'),'retained')
        self.assertEqual(self.m.material_records(),captured.materials)
        self.assertEqual(self.m.layer_records(),captured.layers)

    def test_warm_snapshot_materials_and_layers_are_not_cached_by_object_identity(self):
        oid = self.add('metadata')
        material = r3.Material();material.Name='reference'
        material.DiffuseColor=(100,50,25,255)
        index = self.m.file.Materials.Add(material)
        before = self.m.snapshot()
        self.m.file.Materials[index].DiffuseColor=(10,20,30,255)
        self.m.file.Layers[0].Color=(44,55,66,255)
        after = self.m.snapshot()
        self.assertNotEqual(before.materials,after.materials,'unchanged geometry must not hide edited materials')
        self.assertNotEqual(before.layers,after.layers,'unchanged geometry must not hide edited layers')
        self.assertEqual(before.by_id[oid]['geometry'].Encode(),after.by_id[oid]['geometry'].Encode())
        self.m.restore(before)
        self.assertEqual(self.m.material_records(),before.materials,'restore preserves all material payloads')
        self.assertEqual(self.m.layer_records(),before.layers,'restore preserves layer values')

    def test_missing_observer_is_native_required_before_model_activation(self):
        api = model._registry_api()
        with patch.object(api.observer_api, 'load_observer', side_effect=RuntimeError('native required')):
            with self.assertRaisesRegex(RuntimeError, 'native required'):
                model.NarwhalModel()

    def test_save_and_load_keep_full_attributes_and_identity(self):
        oid = self.add('saved')
        attrs = self.m.file.Objects.FindId(oid).Attributes
        attrs.PlotWeight = 0.75
        attrs.SetUserString('fixture', 'preserve')
        with tempfile.TemporaryDirectory(prefix='nw-registry-model-', dir='/var/tmp') as directory:
            path = Path(directory) / 'fixture.3dm'
            self.assertTrue(self.m.save(str(path)))
            restored = model.NarwhalModel.load(str(path))
            self.addCleanup(restored._object_registry.close)
            self.assertEqual(restored.object_count(), 1)
            obj = restored.file.Objects.FindId(oid)
            self.assertIsNotNone(obj)
            self.assertEqual(obj.Attributes.PlotWeight, 0.75)
            self.assertEqual(obj.Attributes.GetUserString('fixture'), 'preserve')
            self.assertEqual(len(restored.snapshot()), 1)

    def test_render_light_document_stays_on_the_observed_path(self):
        """A light is listed by File3dm.Objects but is not an object row (rhino3dm's
        FindId/Delete reach model geometry only). A document holding one loads, edits,
        undoes (row-wise and whole-table), saves and reloads with the light untouched,
        and the hot count matches the observed rows without rescanning."""
        with tempfile.TemporaryDirectory(prefix='nw-registry-light-', dir='/var/tmp') as directory:
            source = r3.File3dm()
            point = str(source.Objects.AddPoint(r3.Point3d(1, 2, 3)))
            light = r3.Light()
            light.Location = r3.Point3d(0, 0, 9)
            attributes = r3.ObjectAttributes()
            attributes.Name = 'Key light'
            light_id = str(source.Objects.Add(light, attributes))
            path = Path(directory) / 'light.3dm'
            self.assertTrue(source.Write(str(path), 8))
            try:
                loaded = model.NarwhalModel.load(str(path))
            except RuntimeError as error:
                self.fail(f'a document holding a render light left the observed path: {error}')
            self.addCleanup(loaded._object_registry.close)

            def lights(file):
                return [(str(o.Attributes.Id), o.Attributes.Name, o.Geometry.Location.Z)
                        for o in file.Objects if isinstance(o.Geometry, r3.Light)]

            self.assertEqual(lights(loaded.file), [(light_id, 'Key light', 9.0)])
            before = loaded.snapshot()
            self.assertEqual([entry['id'] for entry in before], [point])
            observer = loaded._object_registry.observer
            with patch.object(observer, '_index', side_effect=AssertionError('count rescanned the index')):
                self.assertEqual(loaded.object_count(), 1)
            added = loaded.add_object(r3.Point(r3.Point3d(5, 5, 5)), 'added')[0]
            after = loaded.snapshot()
            loaded.restore(before)
            self.assertEqual(loaded.object_count(), 1)
            loaded.restore(after)
            self.assertEqual(loaded.object_count(), 2)
            layer = r3.Layer()
            layer.Name = 'Extra'
            loaded.file.Layers.Add(layer)
            extra = loaded.snapshot()
            loaded.restore(after)           # the layer table differs: whole-table restore
            loaded.restore(extra)
            self.assertEqual(lights(loaded.file), [(light_id, 'Key light', 9.0)])
            saved = Path(directory) / 'saved.3dm'
            self.assertTrue(loaded.save(str(saved)))
            reread = r3.File3dm.Read(str(saved))
            self.assertEqual(lights(reread), [(light_id, 'Key light', 9.0)])
            self.assertEqual(sorted(str(o.Attributes.Id) for o in reread.Objects
                                    if not isinstance(o.Geometry, r3.Light)), sorted([point, added]))


def mutations():
    binding = model._registry_api().Binding
    original_entry = model.NarwhalModel._entry
    original_swap = model.NarwhalModel._replace_backing_file

    def mutable_attributes(owner, obj, names):
        entry = original_entry(owner, obj, names)
        entry['_attributes'] = obj.Attributes
        return entry

    def stale_backing(owner, file):
        old = owner._object_registry.file
        original_swap(owner, file)
        owner._object_registry.file = old

    import inspect
    import textwrap
    source = textwrap.dedent(inspect.getsource(binding.snapshot))
    anchor = 'observed = self.observer.observe(self.file)'
    assert source.count(anchor)==1
    namespace = {}
    exec(compile(source.replace(anchor,'observed = data'),'<snapshot-second-scan-mutant>','exec'),
         binding.snapshot.__globals__,namespace)
    stale_snapshot = namespace['snapshot']
    check_anchor = 'self.native.check_observation(observed)'
    assert source.count(check_anchor) == 1
    namespace = {}
    exec(compile(source.replace(check_anchor,
                                'self.native.check_observation(self.observer.observe(self.file))'),
                 '<snapshot-third-scan-mutant>', 'exec'), binding.snapshot.__globals__, namespace)
    third_scan = namespace['snapshot']

    count_source = textwrap.dedent(inspect.getsource(binding.count))
    count_anchor = 'host_count = self.observer.object_count(self.file)'
    assert count_source.count(count_anchor) == 1
    namespace = {}
    exec(compile(count_source.replace(count_anchor, 'host_count = len(self.file.Objects)'),
                 '<count-includes-lights-mutant>', 'exec'), binding.count.__globals__, namespace)
    light_count = namespace['count']

    variants = (
        ('reuse-initial-observation', binding, 'snapshot', stale_snapshot,
         'test_snapshot_second_observation_rejects_late_callback_write'),
        ('third-document-serialization', binding, 'snapshot', third_scan,
         'test_snapshot_serializes_the_document_exactly_twice'),
        ('hot-full-scan', binding, 'count', lambda self: self.sync()['count'],
         'test_count_and_display_hot_reads_do_not_scan_or_serialize_document'),
        ('count-includes-lights', binding, 'count', light_count,
         'test_render_light_document_stays_on_the_observed_path'),
        ('missing-native-mark', binding, 'mark', lambda *a, **k: None,
         'test_current_index_and_dirty_journal_are_native'),
        ('mutable-snapshot-attributes', model.NarwhalModel, '_entry', mutable_attributes,
         'test_full_attributes_survive_snapshot_restore'),
        ('stale-backing-file', model.NarwhalModel, '_replace_backing_file', stale_backing,
         'test_private_backing_swap_observes_the_new_file'),
    )
    for label, owner, field, replacement, case in variants:
        log = io.StringIO()
        with patch.object(owner, field, replacement):
            result = unittest.TextTestRunner(stream=log).run(unittest.TestSuite([ModelRegistryTests(case)]))
        if result.errors or not result.failures:
            raise AssertionError(f'expected assertion RED: {label}\n{log.getvalue()}')
        print('RED assertion:', label)
    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(ModelRegistryTests))
    if not result.wasSuccessful():
        raise SystemExit(1)


if __name__ == '__main__':
    if '--mutations' in sys.argv:
        mutations()
    else:
        unittest.main(verbosity=2)
