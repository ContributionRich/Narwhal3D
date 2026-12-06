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
        self.kernel._MASTERS["m-box"] = master_shape
        app = make_app({UUID_A: types.SimpleNamespace(Attributes=types.SimpleNamespace(Id=UUID_A), Geometry=proxy)})
        fake_r3 = types.SimpleNamespace(Mesh=FakeMesh, Brep=FakeBrep, Extrusion=FakeBrep, Curve=FakeCurve)
        fake_occt = FakeOcct()
        fake_arclength = types.SimpleNamespace(length_of=lambda c, tolerance=None: c._length)

        with patch.dict(sys.modules, {"rhino3dm": fake_r3, "narwhal3d.kernel.occt_backend": fake_occt, "narwhal3d.arclength": fake_arclength}):
            rev = self.tools.document_revision_token(app)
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
        self.kernel._MASTERS["m-box"] = master_shape
        app = make_app({UUID_A: types.SimpleNamespace(Attributes=types.SimpleNamespace(Id=UUID_A), Geometry=proxy)})
        fake_r3 = types.SimpleNamespace(Mesh=FakeMesh, Brep=FakeBrep, Extrusion=FakeBrep, Curve=FakeCurve)
        fake_occt = FakeOcct()

        with patch.dict(sys.modules, {"rhino3dm": fake_r3, "narwhal3d.kernel.occt_backend": fake_occt}):
            rev1 = self.tools.document_revision_token(app)
            reader = self.tools.ApplicationReader(app, "test")

            # Mutate the object in a new revision (smaller volume & not airtight).
            master_shape["airtight"] = False
            master_shape["volume"] = 20.0
            app.model.file._encoded = "3dm-v2"
            app.ctx.undo.top_serial = 2
            rev2 = self.tools.document_revision_token(app)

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
            rev = self.tools.document_revision_token(app)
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
            rev = self.tools.document_revision_token(app)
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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", required=True, type=Path)
    parser.add_argument("--mutations", action="store_true")
    args = parser.parse_args()
    LIBRARY = args.library.resolve()
    result = unittest.TextTestRunner(verbosity=2).run(
        unittest.defaultTestLoader.loadTestsFromTestCase(VerifyGeometryTests)
    )
    if not result.wasSuccessful():
        raise SystemExit(1)
    if args.mutations:
        run_mutations()
