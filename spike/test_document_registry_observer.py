#!/usr/bin/env python3
"""Real host tests for the candidate-only read-only openNURBS observer.

Python is necessary to exercise rhino3dm aliases and inspect native archive output.
This decoder is a test oracle, not a production registry or fallback implementation.
"""
from __future__ import annotations

import argparse
import base64
import ctypes
import hashlib
import importlib.util
import json
import subprocess
import os
import tempfile
from pathlib import Path
import struct
import sys
import unittest
import uuid

import rhino3dm as r3

observer = None
rust_check = None
core = None


def decode(data):
    assert type(data) is bytes and data[:8] in (b'NWOBS01\0', b'NWRAW01\0')
    count, = struct.unpack_from('<I', data, 8)
    offset = 12
    rows = []
    for _ in range(count):
        oid = data[offset:offset + 36].decode('ascii')
        assert str(uuid.UUID(oid)) == oid
        offset += 36
        fields = []
        for _ in range(3):
            length, = struct.unpack_from('<I', data, offset)
            offset += 4
            field = data[offset:offset + length]
            assert len(field) == length
            offset += length
            fields.append(field)
        rows.append((oid, fields[0].decode('utf-8'), fields[1], fields[2]))
    assert offset == len(data)
    return rows


def unarchive(data, reference):
    encoded = reference.Encode()
    encoded['archive3dm'] = 80
    encoded['data'] = base64.b64encode(data).decode('ascii')
    result = r3.CommonObject.Decode(encoded)
    assert result is not None, 'observer archive cannot be read by installed rhino3dm'
    return result


class ObserverTests(unittest.TestCase):
    def setUp(self):
        self.file = r3.File3dm()
        layer = r3.Layer()
        layer.Name = 'Default'
        self.file.Layers.Add(layer)

    def add(self, geom=None, name='same'):
        attrs = r3.ObjectAttributes()
        attrs.Name = name
        return str(self.file.Objects.Add(geom or r3.Point(r3.Point3d(1, 0, 0)), attrs))

    def test_index_does_not_serialize_geometry_and_preserves_names(self):
        oid = self.add(r3.Sphere(r3.Point3d(0, 0, 0), 2).ToBrep(), name='海')
        data = observer.index(self.file)
        self.assertEqual(data[:12], b'NWIDX02\0\1\0\0\0')
        self.assertEqual(data[12:48].decode('ascii'), oid)
        length, = struct.unpack_from('<I', data, 48)
        self.assertEqual(data[52:52 + length].decode('utf-8'), '海')
        self.assertEqual(data[52 + length:], b'\0\0\0\0', 'no master key')
        self.file.Objects.FindId(oid).Geometry.Transform(r3.Transform.Translation(4, 0, 0))
        self.assertEqual(observer.index(self.file), data)

    def test_index_and_masters_carry_the_master_key_the_geometry_names(self):
        keyed = r3.Sphere(r3.Point3d(0, 0, 0), 2).ToBrep()
        keyed.SetUserString('narwhal3d:kernelshape', 'm-0123abc')   # key match ignores case
        keyed.SetUserString('other', 'x')
        first, second = self.add(keyed, name='a'), self.add(name='b')
        data = observer.index(self.file)
        self.assertEqual(data[:12], b'NWIDX02\0\2\0\0\0')
        row = bytes((len('a'),)) + b'\0\0\0a' + bytes((9,)) + b'\0\0\0m-0123abc'
        self.assertEqual(data[12:48].decode('ascii') + data[48:48 + len(row)].hex(),
                         first + row.hex())
        self.assertTrue(data.endswith(second.encode() + b'\1\0\0\0b\0\0\0\0'))
        missing = '00000000-0000-0000-0000-0000000000ff'
        part = observer.masters(self.file, (second, missing, first, first))
        self.assertEqual(part[:12], b'NWIDX02\0\2\0\0\0')
        self.assertEqual(part[12:], data[12 + 36 + len(row):] + data[12:12 + 36 + len(row)])
        keyed.SetUserString('narwhal3d:kernelshape', 'm 1')       # detached: no effect
        self.file.Objects.FindId(first).Geometry.SetUserString('Narwhal3D:KernelShape', 'm é')
        with self.assertRaisesRegex(RuntimeError, 'master key not admissible'):
            observer.index(self.file)

    def test_complete_attribute_copy_is_detached(self):
        oid = self.add(name='all fields')
        original = self.file.Objects.FindId(oid).Attributes
        original.PlotWeight = 0.75
        original.AddToGroup(9)
        original.SetUserString('.hidden', 'value')
        original.Visible = False
        before = original.Encode()
        holder = r3.File3dm()
        cloned = observer.copy_attributes(self.file, oid, holder)
        self.assertIsInstance(cloned, r3.ObjectAttributes)
        self.assertEqual(cloned.Encode(), before)
        self.assertEqual(list(cloned.GetGroupList2()), [9])
        self.assertEqual(cloned.PlotWeight, 0.75)
        cloned.Name = 'detached'
        cloned.SetUserString('.hidden', 'detached value')
        self.assertEqual(original.Encode(), before)
        self.assertEqual(original.Name, 'all fields')

    def test_lazy_open_brep_solidity_query_is_not_a_document_edit(self):
        surface = r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 10), r3.Interval(0, 8))
        oid = self.add(r3.Brep.CreateFromSurface(surface))
        before = observer.observe(self.file)
        self.assertFalse(self.file.Objects.FindId(oid).Geometry.IsSolid)
        self.assertEqual(before, observer.observe(self.file), 'lazy solidity cache is not geometry state')

    def test_lazy_brep_bounding_box_query_is_not_a_document_edit(self):
        plane = r3.Plane(r3.Point3d(2, 3, 0), r3.Vector3d(1, 0, 0), r3.Vector3d(0, 1, 0))
        oid = self.add(r3.Brep.CreateFromSurface(r3.PlaneSurface(plane, r3.Interval(0, 10), r3.Interval(0, 8))))
        before = observer.observe(self.file)
        box = self.file.Objects.FindId(oid).Geometry.GetBoundingBox()
        self.assertEqual((box.Min.X, box.Min.Y, box.Max.X, box.Max.Y), (2, 3, 12, 11))
        self.assertEqual(before, observer.observe(self.file), 'lazy bounding-box cache is not geometry state')

    def test_userdata_copy_counters_are_not_geometry_changes(self):
        oid = self.add()
        obj = self.file.Objects.FindId(oid)
        obj.Geometry.SetUserString('geometry', 'retained')
        obj.Attributes.SetUserString('attribute', 'retained')
        before = observer.observe(self.file)
        self.assertEqual(before, observer.observe_reference(self.file), 'original CRC-enabled writer must be byte-identical')
        raw_before = observer.raw_observe(self.file)
        geometry = obj.Geometry.Duplicate()
        holder = r3.File3dm()
        attributes = observer.copy_attributes(self.file, oid, holder)
        self.file.Objects.Delete(oid)
        self.file.Objects.Add(geometry, attributes)
        self.assertNotEqual(raw_before, observer.raw_observe(self.file))
        self.assertEqual(before, observer.observe(self.file))
        self.assertEqual(before, observer.observe_reference(self.file), 'copy-count normalization remains identical with real CRCs')
        self.assertEqual(self.file.Objects.FindId(oid).Geometry.GetUserString('geometry'), 'retained')
        self.assertEqual(self.file.Objects.FindId(oid).Attributes.GetUserString('attribute'), 'retained')

    def test_crc_elision_preserves_every_witness_payload_byte(self):
        geometries = [r3.Point(r3.Point3d(1, 2, 3)),
            r3.LineCurve(r3.Point3d(0, 0, 0),r3.Point3d(1, 2, 3)),
            r3.Circle(r3.Point3d(2,3,4),5).ToNurbsCurve(),
            r3.NurbsCurve.Create(False,3,[r3.Point3d(0,0,0),r3.Point3d(1,2,0),
                r3.Point3d(2,-1,3),r3.Point3d(4,0,0)]),
            r3.Sphere(r3.Point3d(2,3,4),5).ToBrep(),
            r3.Brep.CreateFromSurface(r3.PlaneSurface(r3.Plane.WorldXY(),r3.Interval(0,5),r3.Interval(0,8))),
            r3.Extrusion.Create(r3.Circle(3).ToNurbsCurve(),7,True)]
        mesh = r3.Mesh()
        for point in ((0,0,0),(1,0,0),(1,1,0),(0,1,0)):mesh.Vertices.Add(*point)
        mesh.Faces.AddFace(0,1,2,3);geometries.append(mesh)
        for index, geometry in enumerate(geometries):
            oid = self.add(geometry,name=f'payload {index} 海')
            obj = self.file.Objects.FindId(oid)
            obj.Geometry.SetUserString('.hidden','geometry Unicode 🐋')
            obj.Attributes.SetUserString('.hidden','attribute Unicode 🐋')
            obj.Attributes.PlotWeight = .75
            obj.Attributes.AddToGroup(index)
            self.assertEqual(observer.observe(self.file),observer.observe_reference(self.file))
            geometry = obj.Geometry.Duplicate()
            geometry.Transform(r3.Transform.Translation(3,4,5))
            holder = r3.File3dm()
            attributes = observer.copy_attributes(self.file,oid,holder)
            self.file.Objects.Delete(oid);self.file.Objects.Add(geometry,attributes)
            self.assertEqual(observer.observe(self.file),observer.observe_reference(self.file))

    def test_fields_past_16_mib_are_carried_as_sha256(self):
        """NWOBS02: three 750000-point clouds (canonical geometry archives past the 16 MiB
        exact-field cap; the 2.25M-vertex mesh application save is the campaign repro) observe with the pinned
        runtime hash as length + SHA-256, decoded by the Rust oracle. Without the hash such a
        field refuses by name. Small rows keep exact bytes; one changed point changes only
        its row's digest; the extra peak RSS of the observation does not scale with the
        archives (one native duplicate + bounded buffers, not the serialized bytes)."""
        if core is None or rust_check is None:
            self.skipTest('explicit application core (--core) and Rust check (--rust-check) required')
        loader_path = Path(__file__).resolve().parents[1] / 'narwhal3d/native_document_observer.py'
        spec = importlib.util.spec_from_file_location('nw_observer_large_fields', loader_path)
        loader = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(loader)
        provider = loader._CompactProvider(ctypes.CDLL(str(core)))
        # Point clouds archive their double coordinates uncompressed: 750000 points are
        # ~18 MB of canonical bytes each (meshes are zlib-compressed and vary with data).
        def cloud(changed=None, points=750_000):
            result = r3.PointCloud()
            for k in range(points):
                result.Add(r3.Point3d(k, k % 17, k % 31) if k != changed else r3.Point3d(0.5, 0.5, 0.25))
            return result
        mesh = cloud()
        self.assertEqual(mesh.Count, 750_000)
        ids = [self.add(mesh.Duplicate(), name=f'large {k}') for k in range(3)]
        small = self.add(name='small')
        with self.assertRaisesRegex(RuntimeError, 'pinned runtime hash'):
            observer.observe(self.file)

        def rows(data):
            self.assertEqual(data[:8], b'NWOBS02\0')
            with tempfile.TemporaryDirectory() as folder:
                path = Path(folder) / 'witness'
                path.write_bytes(data)
                result = subprocess.run([str(rust_check), str(path)], capture_output=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stderr)
            return {row['id']: row for row in json.loads(result.stdout)['rows']}

        data = observer.observe(self.file, provider.capsule)
        self.assertLess(len(data), 64 * 1024)
        first = rows(data)
        for oid in ids:
            self.assertGreater(first[oid]['lengths'][0], 16 * 1024 * 1024)
            self.assertEqual(first[oid]['geometry_bytes'], 0)
            self.assertGreater(first[oid]['attribute_bytes'], 0)
        # Equal clouds, different attributes (id, name): equal lengths, distinct row digests.
        self.assertEqual(len({first[oid]['lengths'][0] for oid in ids}), 1)
        self.assertEqual(len({first[oid]['digest'] for oid in ids}), 3)
        # Every NWOBS02 row has a fingerprint; a small row still travels exact.
        self.assertIsNotNone(first[small]['digest'])
        self.assertGreater(first[small]['geometry_bytes'], 0)
        self.assertEqual(observer.observe(self.file, provider.capsule), data, 'repeatable')
        # One changed point of one cloud (same id, same attributes) changes only its row.
        changed = cloud(changed=1234)
        holder = r3.File3dm()
        attributes = observer.copy_attributes(self.file, ids[1], holder)
        self.file.Objects.Delete(ids[1]); self.file.Objects.Add(changed, attributes)
        second = rows(observer.observe(self.file, provider.capsule))
        self.assertEqual(second[ids[1]]['lengths'], first[ids[1]]['lengths'])
        self.assertNotEqual(second[ids[1]]['digest'], first[ids[1]]['digest'])
        for oid in (ids[0], ids[2]):
            self.assertEqual(second[oid]['digest'], first[oid]['digest'])
        # Exact bytes are budgeted (64 MiB per batch): five ~14 MB clouds, each under the
        # 16 MiB field cap, travel exact until the budget is spent, then as digests.
        for oid in ids + [small]:
            self.file.Objects.Delete(oid)
        medium = cloud(points=600_000)
        budgeted = [self.add(medium.Duplicate(), name=f'medium {k}') for k in range(5)]
        third = rows(observer.observe(self.file, provider.capsule))
        sizes = [third[oid]['lengths'][0] for oid in budgeted]
        self.assertTrue(all(12 * 2**20 < n <= 16 * 2**20 for n in sizes), sizes)
        exact = [third[oid]['geometry_bytes'] > 0 for oid in budgeted]
        self.assertEqual(exact, [True] * 4 + [False], 'the fifth exceeds the 64 MiB budget')
        self.assertEqual(len(set(sizes)), 1)
        # Alone, the digested fifth travels exact -- with the same row fingerprint.
        for oid in budgeted[:4]:
            self.file.Objects.Delete(oid)
        alone = rows(observer.observe(self.file, provider.capsule))
        self.assertGreater(alone[budgeted[4]]['geometry_bytes'], 0)
        self.assertEqual(alone[budgeted[4]]['digest'], third[budgeted[4]]['digest'])
        self.file.Objects.Delete(budgeted[4])
        for k, oid in enumerate(ids):
            geometry = changed if k == 1 else mesh
            attributes = r3.ObjectAttributes()
            attributes.Name = f'large {k}'
            self.file.Objects.Add(geometry.Duplicate(), attributes)
        # Peak memory, measured in a fresh process: clear VmHWM after the read, observe once.
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'large.3dm'
            self.assertTrue(self.file.Write(str(path), 8))
            probe = (
                'import ctypes,importlib.util,json,sys,rhino3dm as r3\n'
                'spec=importlib.util.spec_from_file_location("_narwhal_document_observer",sys.argv[1])\n'
                'o=importlib.util.module_from_spec(spec);spec.loader.exec_module(o)\n'
                'spec=importlib.util.spec_from_file_location("loader",sys.argv[3])\n'
                'l=importlib.util.module_from_spec(spec);spec.loader.exec_module(l)\n'
                'p=l._CompactProvider(ctypes.CDLL(sys.argv[2]));f=r3.File3dm.Read(sys.argv[4])\n'
                'kib=lambda k:int(next(x for x in open("/proc/self/status") if x.startswith(k)).split()[1])\n'
                'open("/proc/self/clear_refs","w").write("5");before=kib("VmRSS:")\n'
                'n=len(o.observe(f,p.capsule))\n'
                'print(json.dumps(dict(before=before,peak=kib("VmHWM:"),out=n)))\n')
            result = subprocess.run([sys.executable, '-c', probe, str(Path(observer.__file__)), str(core),
                                     str(loader_path), str(path)], capture_output=True, text=True, timeout=600)
            self.assertEqual(result.returncode, 0, result.stderr)
            memory = json.loads(result.stdout)
        extra = (memory['peak'] - memory['before']) * 1024
        archives = sum(first[oid]['lengths'][0] for oid in ids)
        print(f'NWOBS02 memory: extra peak {extra / 2**20:.1f} MiB for {archives / 2**20:.1f} MiB '
              f'of digested archives (one archive {first[ids[0]]["lengths"][0] / 2**20:.1f} MiB)', flush=True)
        self.assertLess(extra, archives // 2, 'observation memory must not scale with the archives')

    def test_empty_and_repeat_are_stable(self):
        self.assertEqual(decode(observer.observe(self.file)), [])
        self.add()
        self.assertEqual(observer.observe(self.file), observer.observe(self.file))

    def test_raw_name_setter_detected(self):
        oid = self.add()
        before = observer.observe(self.file)
        r3.ObjectAttributes.Name.fset(self.file.Objects.FindId(oid).Attributes, 'changed')
        after = observer.observe(self.file)
        self.assertNotEqual(before, after)
        self.assertEqual(decode(after)[0][1], 'changed')

    def test_same_uuid_same_count_raw_replacement_detected(self):
        oid = self.add()
        before = observer.observe(self.file)
        attrs = self.file.Objects.FindId(oid).Attributes
        self.file.Objects.Delete(oid)
        self.assertEqual(str(self.file.Objects.AddPoint(r3.Point3d(99, 0, 0), attrs)), oid)
        after = observer.observe(self.file)
        self.assertEqual(len(self.file.Objects), 1)
        self.assertNotEqual(before, after)
        row = decode(after)[0]
        self.assertEqual(row[0], oid)
        raw = decode(observer.raw_observe(self.file))[0]
        self.assertEqual(unarchive(raw[2], self.file.Objects.FindId(oid).Geometry).Location.X, 99)

    def test_order_and_deleted_objects(self):
        first, second = self.add(), self.add()
        attrs = self.file.Objects.FindId(first).Attributes
        self.file.Objects.Delete(first)
        self.file.Objects.AddPoint(r3.Point3d(2, 0, 0), attrs)
        self.assertEqual([row[0] for row in decode(observer.observe(self.file))], [second, first])
        self.file.Objects.Delete(second)
        self.assertEqual([row[0] for row in decode(observer.observe(self.file))], [first])

    def test_in_place_geometry_detected(self):
        oid = self.add()
        before = observer.observe(self.file)
        self.file.Objects.FindId(oid).Geometry.Transform(r3.Transform.Translation(4, 0, 0))
        self.assertNotEqual(before, observer.observe(self.file))

    def test_unicode_name(self):
        self.add(name='\u0130\u03a3\U0001f40b\u6d77')
        self.assertEqual(decode(observer.observe(self.file))[0][1], '\u0130\u03a3\U0001f40b\u6d77')

    def test_geometry_user_text_roundtrip(self):
        oid = self.add()
        geometry = self.file.Objects.FindId(oid).Geometry
        before = observer.observe(self.file)
        geometry.SetUserString('recipe-witness', 'exact tree, not mesh')
        after = observer.observe(self.file)
        self.assertNotEqual(before, after)
        restored = unarchive(decode(observer.raw_observe(self.file))[0][2], geometry)
        self.assertEqual(restored.GetUserString('recipe-witness'), 'exact tree, not mesh')

    def test_attributes_user_text_groups_and_plot_weight_roundtrip(self):
        oid = self.add()
        attrs = self.file.Objects.FindId(oid).Attributes
        before = observer.observe(self.file)
        attrs.SetUserString('.hidden', 'preserved')
        user_text = observer.observe(self.file)
        self.assertNotEqual(before, user_text)
        attrs.AddToGroup(7)
        grouped = observer.observe(self.file)
        self.assertNotEqual(user_text, grouped)
        attrs.PlotWeight = 0.75
        after = observer.observe(self.file)
        self.assertNotEqual(grouped, after)
        restored = unarchive(decode(observer.raw_observe(self.file))[0][3], attrs)
        self.assertEqual(restored.GetUserString('.hidden'), 'preserved')
        # rhino3dm decodes attributes as CommonObject, not ObjectAttributes.
        # Normalize BOTH independent archive routes through that same decoder.
        expected = r3.CommonObject.Decode(attrs.Encode())
        self.assertEqual(restored.Encode(), expected.Encode())

    def test_curved_geometry_keeps_exact_archive_and_faces(self):
        shapes = [r3.Sphere(r3.Point3d(0, 0, 0), 2).ToBrep(),
                  r3.Cylinder(r3.Circle(r3.Point3d(0, 0, 0), 2), 5).ToBrep(True, True),
                  r3.Circle(r3.Point3d(0, 0, 0), 2).ToNurbsCurve()]
        for shape in shapes:
            self.add(shape)
        rows = decode(observer.raw_observe(self.file))
        for row, obj in zip(rows, self.file.Objects):
            geometry = obj.Geometry
            restored = unarchive(row[2], geometry)
            self.assertEqual(type(restored), type(geometry))
            if isinstance(geometry, r3.Brep):
                self.assertEqual(len(restored.Faces), len(geometry.Faces))
                self.assertEqual(restored.IsSolid, geometry.IsSolid)
            else:
                self.assertEqual(restored.Degree, 2)
                self.assertTrue(restored.IsRational)
                self.assertEqual(len(restored.Points), 9)

    def test_observation_does_not_change_host_archives(self):
        self.add(r3.Sphere(r3.Point3d(0, 0, 0), 2).ToBrep())
        obj = self.file.Objects[0]
        obj.Attributes.SetUserString('unchanged', 'yes')
        before = (obj.Geometry.Encode(), obj.Attributes.Encode())
        for _ in range(10):
            observer.observe(self.file)
        self.assertEqual(before, (obj.Geometry.Encode(), obj.Attributes.Encode()))

    def test_actual_native_batch_passes_rust_decoder(self):
        if rust_check is None:
            self.skipTest('explicit Rust observation_check executable required')
        first = self.add(name='海🐋')
        second = self.add(r3.Sphere(r3.Point3d(0, 0, 0), 2).ToBrep(), name='sphere')
        data = observer.observe(self.file)
        # /var/tmp keeps Linux scratch off a small tmpfs; Windows has no /var/tmp.
        scratch = '/var/tmp' if os.path.isdir('/var/tmp') else None
        with tempfile.TemporaryDirectory(prefix='nw-observation-', dir=scratch) as directory:
            path = Path(directory) / 'batch.bin'
            path.write_bytes(data)
            result = subprocess.run([str(rust_check), str(path)], capture_output=True, timeout=15)
            self.assertEqual(result.returncode, 0, result.stderr)
            reply = json.loads(result.stdout)
            self.assertEqual(reply['count'], 2)
            self.assertEqual([row['id'] for row in reply['rows']], [first, second])
            self.assertEqual([row['name'] for row in reply['rows']], ['海🐋', 'sphere'])
            for rust_row, native_row in zip(reply['rows'], decode(data)):
                self.assertEqual(rust_row['geometry_bytes'], len(native_row[2]))
                self.assertEqual(rust_row['attribute_bytes'], len(native_row[3]))
            path.write_bytes(data[:-1])
            refused = subprocess.run([str(rust_check), str(path)], capture_output=True, timeout=15)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn(b'observation_truncated', refused.stderr)

    def test_render_light_is_not_an_object_row(self):
        """rhino3dm lists a render light in File3dm.Objects, but FindId/Delete reach model
        geometry only, so a light is not an object row: observe/index list the geometry,
        object_count counts it, and the light passes through untouched."""
        oid = self.add()
        light = r3.Light()
        light.Location = r3.Point3d(0, 0, 9)
        light_id = str(self.file.Objects.Add(light, None))
        self.assertEqual(len(self.file.Objects), 2)
        self.assertIsNone(self.file.Objects.FindId(light_id))
        try:
            rows = decode(observer.observe(self.file))
            index = observer.index(self.file)
        except RuntimeError as error:
            self.fail(f'a render-light document was refused: {error}')
        self.assertEqual([row[0] for row in rows], [oid])
        self.assertEqual(struct.unpack_from('<I', index, 8)[0], 1)
        self.assertEqual(observer.object_count(self.file), 1)
        self.assertEqual(observer.object_count(r3.File3dm()), 0)

    def test_compact_route_observes_a_render_light_document(self):
        """The compact NWWIT01 producer (observe_compact) shares the object-row rule: a
        document holding a render light is observed, with its geometry rows only."""
        if core is None:
            self.skipTest('explicit application core (--core) required for the compact route')
        oid = self.add()
        light = r3.Light()
        light.Location = r3.Point3d(0, 0, 9)
        self.file.Objects.Add(light, None)
        loader_path = Path(__file__).resolve().parents[1] / 'narwhal3d/native_document_observer.py'
        spec = importlib.util.spec_from_file_location('nw_observer_compact_loader', loader_path)
        loader = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(loader)
        provider = loader._CompactProvider(ctypes.CDLL(str(core)))
        try:
            data = observer.observe_compact(self.file, provider.capsule)
        except RuntimeError as error:
            self.fail(f'the compact route refused a render-light document: {error}')
        self.assertEqual(data[:8], b'NWWIT01\0')
        self.assertEqual(struct.unpack_from('<I', data, 16)[0], 1)
        self.assertEqual(data[20:56].decode('ascii'), oid)

    def test_compact_witness_matches_legacy_and_detects_each_change(self):
        """NWWIT01 is the Linux default witness: per row it must equal SHA256(LE64(geometry
        length) || canonical geometry || canonical attributes) of the legacy NWOBS01 fields,
        and a proxy-only Transform, a user-string-only edit and an attribute-flag-only edit
        must each change exactly that row's digest."""
        if core is None:
            self.skipTest('explicit application core (--core) required for the compact route')
        brep = r3.Sphere(r3.Point3d(0, 0, 0), 2).ToBrep()
        brep.SetUserString('Narwhal3D:Recipe', '{"kind": "sphere"}')
        target = self.add(brep, name='proxy')
        other = self.add(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(1, 2, 3)), name='line')
        loader_path = Path(__file__).resolve().parents[1] / 'narwhal3d/native_document_observer.py'
        spec = importlib.util.spec_from_file_location('nw_observer_compact_parity', loader_path)
        loader = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(loader)
        provider = loader._CompactProvider(ctypes.CDLL(str(core)))

        def compact_rows():
            data = observer.observe_compact(self.file, provider.capsule)
            self.assertEqual(data[:8], b'NWWIT01\0')
            count, = struct.unpack_from('<I', data, 16)
            offset, rows = 20, {}
            for _ in range(count):
                oid = data[offset:offset + 36].decode('ascii')
                offset += 36
                length, = struct.unpack_from('<I', data, offset)
                offset += 4 + length
                geometry_length, attributes_length = struct.unpack_from('<QQ', data, offset)
                offset += 16
                rows[oid] = (geometry_length, attributes_length, data[offset:offset + 32])
                offset += 32
            self.assertEqual(offset, len(data))
            return rows

        def legacy_rows():
            rows = {}
            for oid, _name, geometry, attributes in decode(observer.observe(self.file)):
                digest = hashlib.sha256(struct.pack('<Q', len(geometry)) + geometry + attributes)
                rows[oid] = (len(geometry), len(attributes), digest.digest())
            return rows

        before = compact_rows()
        self.assertEqual(before, legacy_rows(), 'compact and legacy witnesses differ')
        edits = (
            ('bare proxy-only Transform', lambda: self.file.Objects.FindId(target).Geometry.Transform(
                r3.Transform.Translation(3, 0, 0))),
            ('user-string-only edit', lambda: self.file.Objects.FindId(target).Geometry.SetUserString(
                'Narwhal3D:Recipe', '{"kind": "sphere", "r": 2}')),
            ('attribute-flag-only edit', lambda: setattr(
                self.file.Objects.FindId(target).Attributes, 'Visible', False)),
        )
        for label, edit in edits:
            edit()
            after = compact_rows()
            self.assertNotEqual(after[target], before[target], f'compact missed a {label}')
            self.assertEqual(after[other], before[other], f'{label} changed another row')
            self.assertEqual(after, legacy_rows(), f'compact and legacy differ after a {label}')
            before = after

    def test_wrong_type_refuses(self):
        for obj in (None, 7, r3.Point(r3.Point3d(0, 0, 0)), self.file.Objects):
            with self.assertRaises((TypeError, AttributeError, ValueError)):
                observer.observe(obj)
            with self.assertRaises((TypeError, AttributeError, ValueError)):
                observer.object_count(obj)

    def test_oversized_name_refuses(self):
        self.add(name='x' * 4097)
        with self.assertRaisesRegex(RuntimeError, 'name limit'):
            observer.observe(self.file)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--library', required=True, type=Path)
    parser.add_argument('--case', choices=unittest.defaultTestLoader.getTestCaseNames(ObserverTests))
    parser.add_argument('--rust-check', type=Path)
    parser.add_argument('--core', type=Path)
    args = parser.parse_args()
    rust_check = args.rust_check.resolve() if args.rust_check else None
    core = args.core.resolve() if args.core else None
    spec = importlib.util.spec_from_file_location('_narwhal_document_observer', args.library.resolve())
    observer = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(observer)
    suite = (unittest.TestSuite([ObserverTests(args.case)]) if args.case else
             unittest.defaultTestLoader.loadTestsFromTestCase(ObserverTests))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    raise SystemExit(not result.wasSuccessful())
