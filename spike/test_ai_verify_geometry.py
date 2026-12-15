#!/usr/bin/env python3
"""End-to-end fresh exact-geometry verification tests (DLL parity + host glue + mutations)."""
from __future__ import annotations

import argparse
import importlib
import json
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "spike"))
import test_ai_workflow as base  # noqa: E402

LIBRARY = None
DOCUMENT = "00000000000000000000000000000001"
UUID_A = "00000000-0000-0000-0000-00000000000a"
UUID_B = "00000000-0000-0000-0000-00000000000b"


class FixtureBinding:
    """Synthetic SDK bytes exercise the same Rust witness adapter as actual SDK tests."""
    def __init__(self, file):
        from narwhal3d.native_object_registry import Registry
        self.file = file
        self.native = Registry()

    def verification_witness(self, object_id, units, tolerance, master):
        import struct
        data = bytearray(b'NWOBS01\0' + struct.pack('<I', len(self.file.Objects._items)))
        for oid, obj in self.file.Objects._items.items():
            data.extend(oid.encode())
            for field in (b'fixture', self.file._encoded.encode(), b'attributes'):
                data.extend(struct.pack('<I', len(field)))
                data.extend(field)
        return self.native._observed('verification_witness', bytes(data),
            revision=self.native.info()['revision'], id=object_id, units=units,
            tolerance=tolerance, master=master)['revision_token']


class FakeFile:
    def __init__(self, objects, encoded="3dm-v1"):
        self.Objects = objects
        self._encoded = encoded

    def Encode(self):
        return self._encoded


class FakeObjTable:
    def __init__(self, items):
        self._items = {k.lower(): v for k, v in items.items()}

    def FindId(self, oid):
        return self._items.get(str(oid).lower())

    def __len__(self):
        return len(self._items)


class FakeMesh:
    IsValid = True


class FakeBrep:
    def __init__(self, *, tags=None, is_solid=True, is_valid=True):
        self.tags = dict(tags or {})
        self.IsValid = is_valid
        self.IsSolid = is_solid

    def GetUserString(self, key):
        return self.tags.get(key, "")


class FakeCurve:
    def __init__(self, *, length=10.0, bounds=((0.0, 0.0, 0.0), (10.0, 0.0, 0.0)), is_valid=True):
        self.IsValid = is_valid
        self._length = length
        self._bounds = bounds

    def GetBoundingBox(self):
        p0 = types.SimpleNamespace(X=self._bounds[0][0], Y=self._bounds[0][1], Z=self._bounds[0][2])
        p1 = types.SimpleNamespace(X=self._bounds[1][0], Y=self._bounds[1][1], Z=self._bounds[1][2])
        return types.SimpleNamespace(Min=p0, Max=p1)


class FakeOcct:
    def __init__(self, *, airtight=True, solid_count=1, face_types=None, volume=24.0, bounds=None):
        self._airtight = airtight
        self._solid_count = solid_count
        self._face_types = dict(face_types or {"PLANE": 6})
        self._volume = volume
        self._bounds = bounds or ((0.0, 0.0, 0.0), (2.0, 3.0, 4.0))

    def shape_to_bytes(self, shape, triangles=False):
        return json.dumps(shape, sort_keys=True).encode()

    def shape_from_bytes(self, data):
        return json.loads(data)

    def document_clear_cache_flags(self, shape):
        return shape

    def is_airtight(self, shape):
        return shape.get("airtight", self._airtight) if isinstance(shape, dict) else self._airtight

    def solid_count(self, shape):
        return shape.get("solid_count", self._solid_count) if isinstance(shape, dict) else self._solid_count

    def face_types(self, shape):
        return shape.get("face_types", self._face_types) if isinstance(shape, dict) else self._face_types

    def volume(self, shape):
        return shape.get("volume", self._volume) if isinstance(shape, dict) else self._volume

    def tight_bbox(self, shape):
        return shape.get("bounds", self._bounds) if isinstance(shape, dict) else self._bounds

    def from_recipe(self, recipe):
        return dict(recipe)


def make_app(objects, *, encoded="3dm-v1", top_serial=1, units="Millimeters", tolerance=0.01):
    file_obj = FakeFile(FakeObjTable(objects), encoded=encoded)
    model = types.SimpleNamespace(
        file=file_obj,
        _object_registry=FixtureBinding(file_obj),
        unit_system=lambda: units,
        absolute_tolerance=lambda: tolerance,
        current_layer_index=0,
    )
    ctx = types.SimpleNamespace(
        undo=types.SimpleNamespace(top_serial=top_serial),
        selected_objects=lambda: (),
    )
    return types.SimpleNamespace(
        model=model,
        ctx=ctx,
        active_command=None,
        doc_title=lambda: "Fixture",
        doc_modified=lambda: False,
    )


class VerifyGeometryTests(unittest.TestCase):
    def setUp(self):
        self.tools = importlib.import_module("narwhal3d.automation_tools")
        self.kernel = importlib.import_module("narwhal3d.kernel")
        self.state = base.ai.AssistantState(
            provider=base.ai.set_provider("openai_compatible", "fixture", credential_env="TEST_KEY")
        )
        self.session = base.ai.WorkflowSession(
            self.state, DOCUMENT, allow_reads=True, library_path=LIBRARY
        )
        self.addCleanup(self.session.close)
        self.addCleanup(self.kernel.forget_masters)

    def _run_verify(self, reader, args, *, call_id="v1"):
        p = self.session.prepare(DOCUMENT, user_text="Verify geometry")
        outcome = self.session.finish(
            base.send(p, base.payload("openai_compatible", "", [(call_id, "narwhal_verify", args)])),
            DOCUMENT,
        )
        self.assertEqual(outcome["status"], "tool_calls", outcome)
        row = self.session.read_tool_result(outcome["token"], call_id, reader, DOCUMENT)
        self.session.record_results(outcome["token"], [row], DOCUMENT)
        self.assertFalse(row["is_error"])
        return row["output"]

    def test_verified_true_on_matching_exact_master_and_revision(self):
        master_shape = {"airtight": True, "solid_count": 1, "face_types": {"PLANE": 6}, "volume": 24.0, "bounds": ((0.0, 0.0, 0.0), (2.0, 3.0, 4.0))}
        proxy = FakeBrep(tags={self.kernel.REPRESENTATION_KEY: self.kernel.ANALYTIC_MASTER, self.kernel.MASTER_KEY: "m-box"}, is_solid=False)
        self.kernel._evict("m-box")
        self.kernel._publish_master("m-box", master_shape)
        app = make_app({UUID_A: types.SimpleNamespace(Attributes=types.SimpleNamespace(Id=UUID_A), Geometry=proxy)})
        fake_r3 = types.SimpleNamespace(Mesh=FakeMesh, Brep=FakeBrep, Extrusion=FakeBrep, Curve=FakeCurve)
        fake_occt = FakeOcct()
        fake_arclength = types.SimpleNamespace(length_of=lambda c, tolerance=None: c._length)

        with patch.dict(sys.modules, {"rhino3dm": fake_r3, "narwhal3d.kernel.occt_backend": fake_occt, "narwhal3d.arclength": fake_arclength}):
            rev = self.tools.document_revision_token(app, UUID_A)
            reader = self.tools.ApplicationReader(app, "test")
            out = self._run_verify(reader, {
                "call_id": "box1",
                "object_id": UUID_A,
                "expected_revision": rev,
                "claims": {
                    "solid": True,
                    "airtight": True,
                    "face_types": {"PLANE": 6},
                    "volume": 24.0,
                    "bounds": [[0.0, 0.0, 0.0], [2.0, 3.0, 4.0]],
                    "units": "Millimeters",
                },
            })
        self.assertTrue(out["verified"], out)
        self.assertTrue(out["current_geometry_verified"], out)
        self.assertEqual(out["status"], "verified")
        self.assertEqual(out["remaining"], [])

    def test_change_breaking_claim_and_stale_revision_fail_closed(self):
        master_shape = {"airtight": True, "solid_count": 1, "face_types": {"PLANE": 6}, "volume": 24.0, "bounds": ((0.0, 0.0, 0.0), (2.0, 3.0, 4.0))}
        proxy = FakeBrep(tags={self.kernel.REPRESENTATION_KEY: self.kernel.ANALYTIC_MASTER, self.kernel.MASTER_KEY: "m-box"})
        self.kernel._evict("m-box")
        self.kernel._publish_master("m-box", master_shape)
        app = make_app({UUID_A: types.SimpleNamespace(Attributes=types.SimpleNamespace(Id=UUID_A), Geometry=proxy)})
        fake_r3 = types.SimpleNamespace(Mesh=FakeMesh, Brep=FakeBrep, Extrusion=FakeBrep, Curve=FakeCurve)
        fake_occt = FakeOcct()

        with patch.dict(sys.modules, {"rhino3dm": fake_r3, "narwhal3d.kernel.occt_backend": fake_occt}):
            rev1 = self.tools.document_revision_token(app, UUID_A)
            reader = self.tools.ApplicationReader(app, "test")

            # Mutate the object in a new revision (smaller volume & not airtight).
            master_shape["airtight"] = False
            master_shape["volume"] = 20.0
            app.model.file._encoded = "3dm-v2"
            app.ctx.undo.top_serial = 2
            rev2 = self.tools.document_revision_token(app, UUID_A)

            # Old revision -> stale code
            stale_out = self._run_verify(reader, {
                "call_id": "box1",
                "object_id": UUID_A,
                "expected_revision": rev1,
                "claims": {"airtight": True, "volume": 24.0},
            }, call_id="v_stale")
            self.assertFalse(stale_out["verified"])
            self.assertEqual(stale_out["status"], "stale")
            self.assertEqual(stale_out["code"], "stale_document_revision")

            # Current revision, broken claims -> verified:false with specific reasons
            bad_out = self._run_verify(reader, {
                "call_id": "box1",
                "object_id": UUID_A,
                "expected_revision": rev2,
                "claims": {"airtight": True, "volume": 24.0},
            }, call_id="v_broken")
            self.assertFalse(bad_out["verified"])
            self.assertFalse(bad_out["current_geometry_verified"])
            self.assertIn("airtight_mismatch", bad_out["remaining"])
            self.assertIn("volume_out_of_tolerance", bad_out["remaining"])

    def test_mesh_and_proxy_without_master_are_never_measured_or_verified(self):
        mesh_geom = FakeMesh()
        dangling_proxy = FakeBrep(tags={self.kernel.REPRESENTATION_KEY: self.kernel.ANALYTIC_MASTER, self.kernel.MASTER_KEY: "missing-master"})
        app = make_app({
            UUID_A: types.SimpleNamespace(Attributes=types.SimpleNamespace(Id=UUID_A), Geometry=mesh_geom),
            UUID_B: types.SimpleNamespace(Attributes=types.SimpleNamespace(Id=UUID_B), Geometry=dangling_proxy),
        })
        fake_r3 = types.SimpleNamespace(Mesh=FakeMesh, Brep=FakeBrep, Extrusion=FakeBrep, Curve=FakeCurve)
        fake_occt = FakeOcct()

        with patch.dict(sys.modules, {"rhino3dm": fake_r3, "narwhal3d.kernel.occt_backend": fake_occt}):
            rev = self.tools.document_revision_token(app, UUID_A)
            reader = self.tools.ApplicationReader(app, "test")
            for idx, oid in enumerate((UUID_A, UUID_B)):
                out = self._run_verify(reader, {
                    "call_id": f"m{idx}",
                    "object_id": oid,
                    "expected_revision": rev,
                    "claims": {"solid": True},
                }, call_id=f"v_refuse_{idx}")
                self.assertFalse(out["verified"])
                self.assertEqual(out["reason"], "non_authoritative_geometry_measurement")

    def test_exact_curve_length_verification(self):
        curve = FakeCurve(length=12.5, bounds=((0.0, 0.0, 0.0), (12.5, 0.0, 0.0)))
        app = make_app({UUID_A: types.SimpleNamespace(Attributes=types.SimpleNamespace(Id=UUID_A), Geometry=curve)})
        fake_r3 = types.SimpleNamespace(Mesh=FakeMesh, Brep=FakeBrep, Extrusion=FakeBrep, Curve=FakeCurve)
        fake_arclength = types.SimpleNamespace(length_of=lambda c, tolerance=None: c._length)

        with patch.dict(sys.modules, {"rhino3dm": fake_r3, "narwhal3d.arclength": fake_arclength}):
            rev = self.tools.document_revision_token(app, UUID_A)
            reader = self.tools.ApplicationReader(app, "test")
            ok_out = self._run_verify(reader, {
                "call_id": "c1",
                "object_id": UUID_A,
                "expected_revision": rev,
                "claims": {"curve_length": 12.5, "bounds": [[0.0, 0.0, 0.0], [12.5, 0.0, 0.0]]},
            }, call_id="v_c_ok")
            self.assertTrue(ok_out["verified"], ok_out)

            bad_out = self._run_verify(reader, {
                "call_id": "c1",
                "object_id": UUID_A,
                "expected_revision": rev,
                "claims": {"curve_length": 13.0},
            }, call_id="v_c_bad")
            self.assertFalse(bad_out["verified"])
            self.assertEqual(bad_out["reason"], "curve_length_out_of_tolerance")


class RealSdkVerificationTests(unittest.TestCase):
    """Actual SDK/OCCT/registry/Undo boundary; no fake geometry or revision producer."""
    _run_verify = VerifyGeometryTests._run_verify

    def setUp(self):
        VerifyGeometryTests.setUp(self)
        from narwhal3d import native_document_observer as observer_api
        # Production gives each registry a distinct wrapper owning its exact core.
        selected = patch.object(observer_api, 'load_observer', side_effect=lambda:
            observer_api.load_candidate(OBSERVER_LIBRARY, OBSERVER_RECEIPT))
        selected.start()
        self.addCleanup(selected.stop)
        from narwhal3d.model import NarwhalModel
        from narwhal3d.undo import UndoStack
        self.model = NarwhalModel()
        self.addCleanup(self.model._object_registry.close)
        self.undo = UndoStack()
        self.app = types.SimpleNamespace(model=self.model,
            ctx=types.SimpleNamespace(undo=self.undo, selected_objects=lambda: ()),
            active_command=None, doc_title=lambda: 'Real SDK', doc_modified=lambda: False)
        self.reader = self.tools.ApplicationReader(self.app, 'real-sdk')
        self.call_number = 0

    def line(self):
        import rhino3dm as r3
        return self.model.add_object(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(3, 4, 0)), 'line')[0]

    def token(self, oid):
        return self.tools.document_revision_token(self.app, oid)

    def verify(self, oid, rev, claims):
        self.call_number += 1
        return self._run_verify(self.reader, dict(call_id='inspect', object_id=oid,
            expected_revision=rev, claims=claims), call_id=f'real{self.call_number}')

    def test_unchanged_line_repeat_stable_edit_stale_id_and_read(self):
        import rhino3dm as r3
        oid = self.line()
        rev = self.token(oid)
        self.assertIsInstance(rev, str)
        self.assertEqual([self.token(oid) for _ in range(4)], [rev] * 4)
        self.assertTrue(self.verify(oid, rev, {'curve_length': 5.0})['verified'])
        read = self.reader.read('narwhal.object_summary', {'object_id': oid})
        self.assertEqual(read['revision_token'], rev)
        self.model.replace_geometry(oid, r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(6, 8, 0)))
        self.assertNotEqual(self.token(oid), rev)
        self.assertEqual(self.verify(oid, rev, {'curve_length': 5.0})['status'], 'stale')
        self.model.remove_object(oid)
        self.assertIsNone(self.tools.measure_current_geometry(self.app, oid))
        self.assertFalse(self.verify(oid, rev, {'curve_length': 5.0})['verified'])

    def test_adjacent_document_tolerance_bits_change_the_witness(self):
        import math
        oid = self.line()
        before = self.model._object_registry.native.info()
        value, tokens = 1e-9, []
        for _ in range(4):
            self.model.file.Settings.ModelAbsoluteTolerance = value
            self.assertEqual(self.model.absolute_tolerance(), value)
            tokens.append(self.token(oid))
            value = math.nextafter(value, math.inf)
        self.assertEqual(len(set(tokens)), 4, 'adjacent SDK tolerance doubles must not collapse on the JSON wire')
        self.assertEqual(self.model._object_registry.native.info(), before)

    def test_current_master_not_proxy_and_replaced_master_invalidates(self):
        import rhino3dm as r3
        from narwhal3d.kernel import occt_backend as occt
        proxy = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 1))))
        self.kernel.register_master(proxy, occt.from_recipe({"kind": "cylinder", "radius": 2, "height": 5}))
        oid = self.model.add_object(proxy, 'exact cylinder')[0]
        rev = self.token(oid)
        before = self.model.object_registry_revision()
        claims = {'solid': True, 'airtight': True, 'volume': 20 * 3.141592653589793,
                  'face_types': {'CYLINDER': 1, 'PLANE': 2}}
        for _ in range(3):
            out = self.verify(oid, rev, claims)
            self.assertTrue(out['verified'], out)
            self.assertEqual(self.token(oid), rev)
        self.assertEqual(self.model.object_registry_revision(), before)
        geom = self.model.file.Objects.FindId(oid).Geometry
        # Replace only the registered master, leaving proxy and Undo serial alone.
        self.kernel.register_master(geom, occt.from_recipe({"kind": "cylinder", "radius": 3, "height": 5}))
        self.assertNotEqual(self.token(oid), rev)
        self.assertEqual(self.verify(oid, rev, claims)['status'], 'stale')
        geom.SetUserString(self.kernel.MASTER_KEY, 'missing-real-master')
        self.assertFalse(self.verify(oid, self.token(oid), claims)['verified'])

    def test_identical_input_in_replaced_document_has_different_scope(self):
        from narwhal3d.model import NarwhalModel
        oid = self.line()
        rev = self.token(oid)
        other = NarwhalModel()
        self.addCleanup(other._object_registry.close)
        import rhino3dm as r3
        import uuid
        attrs = r3.ObjectAttributes()
        attrs.Id, attrs.Name = uuid.UUID(oid), 'line'
        self.assertEqual(str(other.file.Objects.AddCurve(
            self.model.file.Objects.FindId(oid).Geometry.Duplicate(), attrs)), oid)
        self.app.model = other
        self.assertNotEqual(self.token(oid), rev)
        self.assertEqual(self.verify(oid, rev, {'curve_length': 5.0})['status'], 'stale')

    def test_mid_read_master_drift_refuses_authority(self):
        import rhino3dm as r3
        from narwhal3d.kernel import occt_backend as occt
        proxy = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 1))))
        self.kernel.register_master(proxy, occt.from_recipe({"kind": "cylinder", "radius": 2, "height": 5}))
        oid = self.model.add_object(proxy, 'drift')[0]
        volume = occt.volume
        def drift(shape):
            result = volume(shape)
            self.kernel.register_master(self.model.file.Objects.FindId(oid).Geometry,
                                        occt.from_recipe({"kind": "cylinder", "radius": 3, "height": 5}))
            return result
        with patch.object(occt, 'volume', side_effect=drift):
            measured = self.tools.measure_current_geometry(self.app, oid)
        self.assertFalse(measured['authoritative_exact_geometry'])

    def test_read_only_verification_preserves_single_undo_redo(self):
        import rhino3dm as r3
        oid = self.line()
        self.undo.begin('edit line')
        self.undo.capture(self.model.snapshot())
        self.model.replace_geometry(oid, r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(6, 8, 0)))
        self.undo.end()
        serial = self.undo.top_serial
        rev = self.token(oid)
        self.assertTrue(self.verify(oid, rev, {'curve_length': 10.0})['verified'])
        self.assertEqual(self.undo.top_serial, serial)
        self.undo.undo(self.model.snapshot(), restore=self.model.restore)
        self.assertTrue(self.verify(oid, self.token(oid), {'curve_length': 5.0})['verified'])
        self.assertNotEqual(self.token(oid), rev)
        self.undo.redo(self.model.snapshot(), restore=self.model.restore)
        self.assertTrue(self.verify(oid, self.token(oid), {'curve_length': 10.0})['verified'])



class CompactSdkVerificationTests(RealSdkVerificationTests):
    """Same authoritative registry and SDK, with its separately qualified opt-in pair."""
    def test_large_native_fixture_witness_is_fresh_and_read_only(self):
        import rhino3dm as r3
        document = r3.File3dm.Read(str(LARGE_FIXTURE))
        self.assertIsNotNone(document)
        self.assertEqual(len(document.Objects), 8)
        self.model._replace_backing_file(document)
        oid = str(self.model.file.Objects[0].Attributes.Id)
        binding = self.model._object_registry
        before, serial = binding.native.info(), self.undo.top_serial
        token = self.token(oid)
        self.assertEqual(self.token(oid), token)
        self.assertTrue(token.startswith('docobs:'))
        # Native generation/oracle in compact qualification establishes >128 MiB
        # canonical source. A late SDK attribute edit must change the whole witness.
        self.model.file.Objects[7].Attributes.SetUserString('verification-tail', 'changed')
        self.assertNotEqual(self.token(oid), token)
        self.assertEqual(binding.native.info(), before)
        self.assertEqual(self.undo.top_serial, serial)

    def test_full_and_compact_use_the_same_read_only_registry_witness(self):
        oid = self.line()
        binding = self.model._object_registry
        observer = binding.observer
        self.assertTrue(observer.compact_status()['available'])
        info = binding.native.info()
        full = observer._module.observe(self.model.file)
        compact = observer.observe(self.model.file)
        self.assertEqual(full[:8], b'NWOBS01\0')
        self.assertEqual(compact[:8], b'NWWIT01\0')
        options = dict(revision=info['revision'], id=oid,
            units=str(self.model.unit_system()),
            tolerance=float(self.model.absolute_tolerance()), master='')
        expected = binding.native._observed('verification_witness', full, **options)
        self.assertEqual(expected,
            binding.native._observed('verification_witness', compact, **options))
        self.assertEqual(self.token(oid), expected['revision_token'])
        self.assertEqual(binding.native.info(), info)


def run_mutations():
    """Mutation check: skipping airtightness measurement in automation_tools MUST fail."""
    src_path = ROOT / "narwhal3d/automation_tools.py"
    original = src_path.read_text(encoding="utf-8")
    anchor = "airtight = bool(occt.is_airtight(shape))"
    assert original.count(anchor) == 1, "mutation anchor missing"
    mutated = original.replace(anchor, "airtight = True  # MUTATION: skip airtightness check", 1)

    with patch.object(importlib.import_module("narwhal3d.automation_tools"), "measure_current_geometry") as _unused:
        pass
    # Run in-memory mutated module against test_change_breaking_claim_and_stale_revision_fail_closed
    import narwhal3d.automation_tools as mod
    ns = dict(mod.__dict__)
    exec(compile(mutated, str(src_path), "exec"), ns)
    orig_fn = mod.measure_current_geometry
    mod.measure_current_geometry = ns["measure_current_geometry"]
    try:
        suite = unittest.TestSuite([VerifyGeometryTests("test_change_breaking_claim_and_stale_revision_fail_closed")])
        result = unittest.TextTestRunner(verbosity=0).run(suite)
        assert not result.wasSuccessful(), "MUTATION SURVIVED: skipping airtightness did not fail test!"
        print("RED confirmed: skip_airtightness_measurement")
    finally:
        mod.measure_current_geometry = orig_fn

    # Verify restored GREEN
    suite = unittest.TestSuite([VerifyGeometryTests("test_change_breaking_claim_and_stale_revision_fail_closed")])
    result = unittest.TextTestRunner(verbosity=0).run(suite)
    assert result.wasSuccessful(), "Restored code did not return to GREEN"
    print("GREEN confirmed after restoration")

    if OBSERVER_LIBRARY:
        guard = 'if document_revision_token(app_state, wanted) != revision_token:'
        assert original.count(guard) == 2
        ns = dict(mod.__dict__)
        exec(compile(original.replace(guard, 'if False:  # MUTATION: trust stale inspection'),
                     str(src_path), 'exec'), ns)
        mod.measure_current_geometry = ns['measure_current_geometry']
        try:
            result = unittest.TextTestRunner(verbosity=0).run(unittest.TestSuite([
                RealSdkVerificationTests('test_mid_read_master_drift_refuses_authority')]))
            assert not result.wasSuccessful(), 'MUTATION SURVIVED: stale master inspection'
            print('RED confirmed: real SDK mid-read master guard')
        finally:
            mod.measure_current_geometry = orig_fn
        result = unittest.TextTestRunner(verbosity=0).run(unittest.TestSuite([
            RealSdkVerificationTests('test_mid_read_master_drift_refuses_authority')]))
        assert result.wasSuccessful(), 'Restored real SDK guard did not return GREEN'
        print('GREEN confirmed: real SDK mid-read master guard restored')


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", required=True, type=Path)
    parser.add_argument("--mutations", action="store_true")
    parser.add_argument("--compact", action="store_true", help="require a qualified compact observer/core pair (the Linux default route)")
    parser.add_argument("--large-fixture", type=Path, help="native compact qualification fixture; required with --compact")
    parser.add_argument("--observer-library", type=Path)
    parser.add_argument("--observer-receipt", type=Path)
    args = parser.parse_args()
    LIBRARY = args.library.resolve()
    LARGE_FIXTURE = args.large_fixture
    OBSERVER_LIBRARY, OBSERVER_RECEIPT = args.observer_library, args.observer_receipt
    if args.compact:
        if not OBSERVER_LIBRARY or not OBSERVER_RECEIPT or not LARGE_FIXTURE:
            parser.error('--compact requires both qualified observer paths and --large-fixture')
        import os
        os.environ['NARWHAL_COMPACT_OBSERVER'] = '1'
    else:
        import os
        # This lane qualifies the legacy NWOBS01 route (Windows' default and the explicit
        # override); compact is Linux's default and has its own --compact lane.
        os.environ['NARWHAL_COMPACT_OBSERVER'] = '0'
    if bool(OBSERVER_LIBRARY) != bool(OBSERVER_RECEIPT):
        parser.error('both qualified observer paths are required')
    result = unittest.TextTestRunner(verbosity=2).run(
        unittest.defaultTestLoader.loadTestsFromTestCase(VerifyGeometryTests)
    )
    if not result.wasSuccessful():
        raise SystemExit(1)
    if OBSERVER_LIBRARY:
        result = unittest.TextTestRunner(verbosity=2).run(
            unittest.defaultTestLoader.loadTestsFromTestCase(
                CompactSdkVerificationTests if args.compact else RealSdkVerificationTests))
        if not result.wasSuccessful():
            raise SystemExit(1)
    if args.mutations:
        run_mutations()
