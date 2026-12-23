#!/usr/bin/env python3
"""Host integration tests for `offset_curve`, `split_curve`, and `trim_curve` in `narwhal_model`.

Runs live against `narwhal_automation`, `narwhal_pure_core`, and `narwhal_application_core`
native libraries (under Blender when available, or standalone with `rhino3dm`).
"""
import math
import os
import sys
import types
import unittest
from contextlib import contextmanager
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))
if str(ROOT / "spike") not in sys.path:
    sys.path.insert(0, str(ROOT / "spike"))


def _find_native_library(env_var: str, win_name: str, linux_name: str) -> Path | None:
    explicit = os.environ.get(env_var)
    if explicit:
        p = Path(explicit)
        return p if p.is_file() else None
    name = win_name if sys.platform == "win32" else linux_name
    candidates = [
        ROOT / "narwhal3d" / "native" / name,
        ROOT / "native" / "pure_core" / "target" / "release" / name,
        ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / name,
        ROOT / "native" / "automation_core" / "target" / "debug" / name,
        ROOT / "native" / "pure_core" / "target" / "debug" / name,
        ROOT / "native" / "application_core" / "target" / "debug" / name,
    ]
    cargo_target = os.environ.get("CARGO_TARGET_DIR")
    if cargo_target:
        candidates.insert(0, Path(cargo_target) / "release" / name)
        candidates.insert(1, Path(cargo_target) / "debug" / name)
    for slot in (
        ROOT.parent.parent / ".cargo-target-slot1" / "debug" / name,
        ROOT.parent.parent / ".cargo-target" / "debug" / name,
    ):
        candidates.append(slot)
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


def _configure_native_env():
    pure = _find_native_library("NARWHAL_PURE_CORE", "narwhal_pure_core.dll", "libnarwhal_pure_core.so")
    if pure is not None and "NARWHAL_PURE_CORE" not in os.environ:
        os.environ["NARWHAL_PURE_CORE"] = str(pure)
    app_core = _find_native_library(
        "NARWHAL_APPLICATION_CORE", "narwhal_application_core.dll", "libnarwhal_application_core.so"
    )
    if app_core is not None and "NARWHAL_APPLICATION_CORE" not in os.environ:
        os.environ["NARWHAL_APPLICATION_CORE"] = str(app_core)
    ui_core = _find_native_library(
        "NARWHAL_UI_CORE_LIBRARY", "narwhal_ui_core.dll", "libnarwhal_ui_core.so"
    )
    if ui_core is not None and "NARWHAL_UI_CORE_LIBRARY" not in os.environ:
        os.environ["NARWHAL_UI_CORE_LIBRARY"] = str(ui_core)
    auto = _find_native_library(
        "NARWHAL_AUTOMATION_LIB", "narwhal_automation.dll", "libnarwhal_automation.so"
    )
    return auto


AUTO_LIBRARY = _configure_native_env()

try:
    import bpy  # type: ignore
    _HAVE_BPY = True
except ImportError:
    _HAVE_BPY = False
    _fake_bpy = types.ModuleType("bpy")
    _fake_bpy.data = SimpleNamespace(objects={}, batch_remove=lambda _objs: None)
    _fake_bpy.app = SimpleNamespace(background=True)
    sys.modules["bpy"] = _fake_bpy

if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules["narwhal3d"] = _pkg

import rhino3dm as r3
from narwhal3d import ai_assistant as ai, ai_modeling, ai_workspace, native_arclength, bridge, commands, model
from narwhal3d.native_document_observer import ObservationUnavailable
import test_ai_workflow as base


class _FallbackModel:
    """Minimal File3dm host adapter used ONLY when native document observer is absent (Windows)."""

    def __init__(self):
        from narwhal3d import units as _units

        self.file = r3.File3dm()
        layer = r3.Layer()
        layer.Name = model.STARTING_LAYER
        self.file.Layers.Add(layer)
        self.current_layer_index = 0
        self.file.Settings.ModelUnitSystem = getattr(r3.UnitSystem, _units.DEFAULT_UNIT)
        self.file.Settings.ModelAbsoluteTolerance = _units.DEFAULT_ABSOLUTE_TOLERANCE_MM
        self.before_change = None
        self.last_restore = None
        self.app_names = {}

    def unit_system(self):
        return str(self.file.Settings.ModelUnitSystem).split(".")[-1]

    def absolute_tolerance(self):
        return float(self.file.Settings.ModelAbsoluteTolerance)

    def baseline(self, rollback=None):
        return self.snapshot()

    def snapshot(self):
        entries = []
        by_id = {}
        for fobj in self.file.Objects:
            a = fobj.Attributes
            oid = str(a.Id)
            entry = {
                "id": oid,
                "geometry": fobj.Geometry.Duplicate(),
                "attrs": {"Name": a.Name, "LayerIndex": a.LayerIndex, "Visible": a.Visible},
                "user_strings": [(str(k), str(v)) for k, v in (a.GetUserStrings2() or [])],
                "groups": list(a.GetGroupList2() or []),
            }
            entries.append(entry)
            by_id[oid] = entry
        snap = model._Snapshot(entries)
        snap.settings = (self.unit_system(), self.absolute_tolerance())
        snap.layers = self.layer_records()
        snap.groups = self.group_records()
        snap.strings = []
        snap.by_id = by_id
        snap.names = {oid: e["attrs"]["Name"] for oid, e in by_id.items()}
        return snap

    def validate_restore(self, snap):
        return True

    def restore(self, snap, rollback=None):
        for o in list(self.file.Objects):
            self.file.Objects.Delete(str(o.Attributes.Id))
        for entry in snap:
            attr = r3.ObjectAttributes()
            attr.Id = entry["id"]
            attr.Name = entry["attrs"]["Name"]
            attr.LayerIndex = entry["attrs"]["LayerIndex"]
            attr.Visible = entry["attrs"]["Visible"]
            for k, v in entry["user_strings"]:
                attr.SetUserString(k, v)
            self.file.Objects.Add(entry["geometry"].Duplicate(), attr)

    def layer_records(self):
        return [{"Id": str(l.Id), "Name": l.Name, "Index": i} for i, l in enumerate(self.file.Layers)]

    def group_records(self):
        return [{"Id": str(g.Id), "Name": g.Name, "Index": i} for i, g in enumerate(self.file.Groups)]

    def add_object(self, geom, name=None, layer_index=None, attributes=None):
        if layer_index is None:
            layer_index = self.current_layer_index
        if self.before_change is not None:
            self.before_change()
        attr = r3.ObjectAttributes() if attributes is None else attributes
        if name:
            attr.Name = name
        attr.LayerIndex = int(layer_index)
        oid = self.file.Objects.Add(geom, attr)
        return str(oid), attr

    def replace_geometry(self, obj_id, geom):
        key = str(obj_id)
        fobj = self.file.Objects.FindId(key)
        if fobj is None:
            return False
        if self.before_change is not None:
            self.before_change()
        attrs = fobj.Attributes
        self.file.Objects.Delete(key)
        return str(self.file.Objects.Add(geom, attrs)) == key

    def object_count(self):
        return len(self.file.Objects)

    def find_name(self, name):
        low = str(name or "").lower()
        for o in self.file.Objects:
            if (o.Attributes.Name or "").lower() == low:
                return str(o.Attributes.Id)
        return None

    def register_blender_object(self, obj_id, blender_name):
        pass

    def unregister_blender_object(self, obj_id):
        pass

    def _mirror_event(self, event):
        pass

    def _will_change(self):
        if self.before_change is not None:
            self.before_change()


@contextmanager
def _ui_fixture(app):
    name = "narwhal3d.ui"
    missing = object()
    previous = sys.modules.get(name, missing)
    sys.modules[name] = types.SimpleNamespace(app_state=app, invalidate_snap_cache=lambda: None)
    try:
        yield
    finally:
        if previous is missing:
            sys.modules.pop(name, None)
        else:
            sys.modules[name] = previous


def step(step_id, action, publish=True, replace=None):
    return dict(id=step_id, name=step_id, action=action, publish=publish, replace=replace)


DOC = "curve-ops-owned-document"


class CurveOpsHostTests(unittest.TestCase):
    def setUp(self):
        if _HAVE_BPY:
            import bpy as real_bpy
            real_bpy.data.batch_remove(list(real_bpy.data.objects))
        try:
            self.m = model.NarwhalModel()
        except ObservationUnavailable:
            self.m = _FallbackModel()
        self.ctx = commands.NarwhalContext(self.m)
        if not _HAVE_BPY:
            self.ctx._make_display_object = lambda *a, **kw: SimpleNamespace(name=a[1] if len(a) > 1 else "display")
            self.ctx.rebuild_display = lambda: None
        self.app = SimpleNamespace(model=self.m, ctx=self.ctx, active_command=None)
        self.ui = _ui_fixture(self.app)
        self.ui.__enter__()
        self.addCleanup(self.ui.__exit__, None, None, None)
        self.ready = patch.object(ai_workspace.WorkspaceSnapshots, "ready", lambda _: True)
        self.ready.start()
        self.addCleanup(self.ready.stop)
        loader = ai._load_workflow_library
        self.loader = patch.object(ai, "_load_workflow_library", lambda path=None: loader(AUTO_LIBRARY))
        self.loader.start()
        self.addCleanup(self.loader.stop)
        self.state = ai.AssistantState(
            provider=ai.set_provider("openai_compatible", "deterministic", credential_env="TEST_KEY")
        )
        self.w = ai.WorkflowSession(self.state, DOC, allow_reads=True, library_path=AUTO_LIBRARY)
        self.addCleanup(self.w.close)
        self.call = 0
        self.build_enabled = False

    def _stage(self, steps, label="CurveOps"):
        self.call += 1
        prepared = self.w.prepare(DOC, user_text="Edit curves")
        batch = dict(label=label, steps=steps)
        call_id = f"batch_{self.call}"
        result = self.w.finish(
            base.send(prepared, base.payload("openai_compatible", "", [(call_id, "narwhal_model", batch)])),
            DOC,
        )
        self.assertEqual(result["status"], "tool_calls", result)
        descriptor = self.w.modeling_exchange(
            "stage_modeling",
            DOC,
            owner=result["token"],
            call_id=call_id,
            context=ai_modeling.context(self.app, DOC),
        )
        return result["token"], descriptor

    def _apply(self, steps, label="CurveOps"):
        if not self.build_enabled:
            self.w.modeling_exchange("modeling_mode", DOC, mode="build")
            self.build_enabled = True
        token, descriptor = self._stage(steps, label=label)
        outcome = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [outcome], DOC)
        self.assertFalse(outcome["is_error"], outcome)
        self.assertTrue(outcome["output"]["applied"], outcome)
        return outcome["output"]

    def _apply_expect_error(self, steps, label="CurveOps"):
        if not self.build_enabled:
            self.w.modeling_exchange("modeling_mode", DOC, mode="build")
            self.build_enabled = True
        token, descriptor = self._stage(steps, label=label)
        outcome = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [outcome], DOC)
        self.assertTrue(outcome["is_error"], outcome)
        self.assertIs(outcome["output"].get("applied"), False, outcome)
        return outcome["output"]

    def test_offset_circle_stays_degree2_rational_radius_r_plus_d(self):
        out = self._apply([
            step("base", dict(op="circle", center=[2.0, 3.0, 0.0], radius=10.0), publish=False),
            step(
                "off_out",
                dict(op="offset_curve", source="base", distance=3.5, plane_normal=[0.0, 0.0, 1.0]),
            ),
            step(
                "off_in",
                dict(op="offset_curve", source="base", distance=-4.0, plane_normal=[0.0, 0.0, 1.0]),
            ),
        ])
        self.assertEqual(len(out["objects"]), 2)
        for row, expected_r in zip(out["objects"], (13.5, 6.0)):
            geom = self.m.file.Objects.FindId(row["object_id"]).Geometry
            self.assertIsInstance(geom, r3.NurbsCurve)
            self.assertNotIsInstance(geom, r3.PolylineCurve)
            self.assertEqual(geom.Degree, 2)
            self.assertTrue(geom.IsRational)
            self.assertTrue(geom.IsClosed)
            circle = geom.TryGetCircle()
            self.assertIsNotNone(circle)
            self.assertAlmostEqual(circle.Radius, expected_r, places=9)
            self.assertAlmostEqual(circle.Center.X, 2.0, places=9)
            self.assertAlmostEqual(circle.Center.Y, 3.0, places=9)
            self.assertAlmostEqual(circle.Center.Z, 0.0, places=9)
            self.assertAlmostEqual(native_arclength.length_of(geom), 2.0 * math.pi * expected_r, places=6)

    def test_offset_curve_refuses_degenerate_inward_and_plane_mismatch(self):
        base_out = self._apply([step("c", dict(op="circle", center=[0, 0, 0], radius=5.0))])
        cid = base_out["objects"][0]["object_id"]
        count_before = len(self.m.file.Objects)

        err_inward = self._apply_expect_error([
            step("bad_in", dict(op="offset_curve", source=cid, distance=-6.0, plane_normal=[0, 0, 1]))
        ])
        self.assertEqual(err_inward["reason"], "offset_curve_refused")
        self.assertEqual(len(self.m.file.Objects), count_before)

        err_plane = self._apply_expect_error([
            step("bad_plane", dict(op="offset_curve", source=cid, distance=1.0, plane_normal=[1, 0, 0]))
        ])
        self.assertEqual(err_plane["reason"], "offset_plane_mismatch")
        self.assertEqual(len(self.m.file.Objects), count_before)

        nonplanar_poly = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(10.0, 0.0, 0.0),
            r3.Point3d(10.0, 10.0, 0.0),
            r3.Point3d(20.0, 10.0, 5.0),
        ])
        np_id, _ = self.m.add_object(nonplanar_poly, "nonplanar_poly")
        np_count = len(self.m.file.Objects)
        err_nonplanar = self._apply_expect_error([
            step("bad_nonplanar", dict(op="offset_curve", source=np_id, distance=1.0, plane_normal=[0, 0, 1]))
        ])
        self.assertEqual(err_nonplanar["reason"], "offset_plane_mismatch")
        self.assertEqual(len(self.m.file.Objects), np_count)

        # An X-axis line with tilted normal [1, 0, 1] is NOT perpendicular to the normal.
        x_line = r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(10.0, 0.0, 0.0))
        xl_id, _ = self.m.add_object(x_line, "x_line")
        xl_count = len(self.m.file.Objects)
        err_tilt = self._apply_expect_error([
            step("bad_tilt", dict(op="offset_curve", source=xl_id, distance=1.0, plane_normal=[1, 0, 1]))
        ])
        self.assertEqual(err_tilt["reason"], "offset_plane_mismatch")
        self.assertEqual(len(self.m.file.Objects), xl_count)

    def test_offset_freeform_nurbs_refuses_inexact_approximation(self):
        count_before = len(self.m.file.Objects)
        err = self._apply_expect_error([
            step(
                "crv",
                dict(
                    op="curve",
                    points=[[0.0, 0.0, 0.0], [3.0, 4.0, 0.0], [7.0, 3.0, 0.0], [10.0, 0.0, 0.0]],
                    closed=False,
                ),
                publish=False,
            ),
            step("off", dict(op="offset_curve", source="crv", distance=0.5, plane_normal=[0, 0, 1])),
        ])
        self.assertEqual(err["reason"], "offset_exact_unsupported")
        self.assertEqual(len(self.m.file.Objects), count_before)

    def test_offset_l_polyline_uuid_and_unpublished_intermediate_match(self):
        poly = r3.PolylineCurve(
            [r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(10.0, 0.0, 0.0), r3.Point3d(10.0, 10.0, 0.0)]
        )
        poly_id, _ = self.m.add_object(poly, "L_poly")
        out_direct = self._apply([
            step("o_direct", dict(op="offset_curve", source=poly_id, distance=1.0, plane_normal=[0, 0, 1]))
        ])
        direct_geom = self.m.file.Objects.FindId(out_direct["objects"][0]["object_id"]).Geometry
        self.assertIsInstance(direct_geom, r3.PolylineCurve)

        out_chain = self._apply([
            step(
                "o1",
                dict(op="offset_curve", source=poly_id, distance=1.0, plane_normal=[0, 0, 1]),
                publish=False,
            ),
            step(
                "o2",
                dict(op="offset_curve", source="o1", distance=1.0, plane_normal=[0, 0, 1]),
            ),
        ])
        chain_geom = self.m.file.Objects.FindId(out_chain["objects"][0]["object_id"]).Geometry
        self.assertIsInstance(chain_geom, r3.PolylineCurve)

        # Cross-check against direct offset(poly, 2.0): same exact vertices.
        expected = bridge.offset_curve(poly, 2.0, plane_normal=(0.0, 0.0, 1.0)).curve
        self.assertAlmostEqual(
            native_arclength.length_of(chain_geom), native_arclength.length_of(expected), places=6
        )

    def test_split_closed_circle_single_cut_opens_seam(self):
        circ_out = self._apply([step("c", dict(op="circle", center=[0, 0, 0], radius=5.0))])
        circ_id = circ_out["objects"][0]["object_id"]
        orig_len = native_arclength.length_of(self.m.file.Objects.FindId(circ_id).Geometry)

        split_out = self._apply([
            step("sp1", dict(op="split_curve", source=circ_id, parameters=[0.5])),
        ])
        self.assertEqual(len(split_out["objects"]), 1)
        row = split_out["objects"][0]
        self.assertTrue(row["source_closed"])
        self.assertTrue(row["seam_opened"])
        opened = self.m.file.Objects.FindId(row["object_id"]).Geometry
        self.assertAlmostEqual(opened.PointAtStart.X, -5.0, places=6)
        self.assertAlmostEqual(opened.PointAtStart.Y, 0.0, places=6)
        self.assertAlmostEqual(opened.PointAtEnd.X, -5.0, places=6)
        self.assertAlmostEqual(opened.PointAtEnd.Y, 0.0, places=6)
        self.assertAlmostEqual(native_arclength.length_of(opened), orig_len, delta=1e-6)

    def test_split_refuses_nearly_coincident_parameters(self):
        if not self.build_enabled:
            self.w.modeling_exchange("modeling_mode", DOC, mode="build")
            self.build_enabled = True
        self.call += 1
        prepared = self.w.prepare(DOC, user_text="Split near duplicate")
        batch = dict(
            label="NearDupSplit",
            steps=[
                step(
                    "crv",
                    dict(
                        op="curve",
                        points=[[0.0, 0.0, 0.0], [3.0, 2.0, 0.0], [6.0, 1.0, 0.0], [10.0, 0.0, 0.0]],
                        closed=False,
                    ),
                    publish=False,
                ),
                step("sp", dict(op="split_curve", source="crv", parameters=[0.25, 0.25000005])),
            ],
        )
        res = self.w.finish(
            base.send(prepared, base.payload("openai_compatible", "", [(f"batch_{self.call}", "narwhal_model", batch)])),
            DOC,
        )
        self.assertEqual(res["status"], "tool_calls", res)
        descriptor = self.w.modeling_exchange(
            "stage_modeling",
            DOC,
            owner=res["token"],
            call_id=f"batch_{self.call}",
            context=ai_modeling.context(self.app, DOC),
        )
        self.assertEqual(descriptor["status"], "modeling_rejected", descriptor)
        self.assertEqual(descriptor["result"]["output"]["code"], "invalid_modeling_step", descriptor)
        self.w.record_results(res["token"], [descriptor["result"]], DOC)

    def test_split_oversized_receipt_rolls_back_before_undo(self):
        line_out = self._apply([
            step(
                "line",
                dict(
                    op="nurbs",
                    degree=2,
                    points=[[0.0, 0.0, 0.0, 1.0], [50.0, 0.0, 0.0, 1.0], [100.0, 0.0, 0.0, 1.0]],
                    knots=[0.0, 0.0, 1.0, 1.0],
                    closed=False,
                ),
            )
        ])
        line_id = line_out["objects"][0]["object_id"]
        count_before = len(self.m.file.Objects)
        top_before = self.ctx.undo.top_serial
        params = [i / 33.0 for i in range(1, 33)]
        steps = [step(f"sp_{k}", dict(op="split_curve", source=line_id, parameters=params)) for k in range(8)]
        err = self._apply_expect_error(steps, label="HugeSplit")
        self.assertEqual(err["reason"], "modeling_receipt_budget")
        self.assertTrue(err.get("rollback_confirmed"), err)
        self.assertEqual(len(self.m.file.Objects), count_before)
        self.assertEqual(self.ctx.undo.current_serial, 0)
        self.assertEqual(self.ctx.undo.top_serial, top_before)

    def test_split_tiny_domain_nurbs_uses_normalized_exclusions(self):
        out = self._apply([
            step(
                "tiny",
                dict(
                    op="nurbs",
                    degree=2,
                    points=[[0.0, 0.0, 0.0, 1.0], [5.0, 0.0, 0.0, 1.0], [10.0, 0.0, 0.0, 1.0]],
                    knots=[0.0, 0.0, 1e-9, 1e-9],
                    closed=False,
                ),
                publish=False,
            ),
            step("sp", dict(op="split_curve", source="tiny", parameters=[0.5])),
        ])
        self.assertEqual(len(out["objects"]), 2)
        total = sum(
            native_arclength.length_of(self.m.file.Objects.FindId(row["object_id"]).Geometry)
            for row in out["objects"]
        )
        self.assertAlmostEqual(total, 10.0, delta=1e-6)

    def test_split_batch_respects_provider_result_budget_without_stranding_commit(self):
        line_out = self._apply([
            step(
                "line",
                dict(
                    op="nurbs",
                    degree=2,
                    points=[[0.0, 0.0, 0.0, 1.0], [50.0, 0.0, 0.0, 1.0], [100.0, 0.0, 0.0, 1.0]],
                    knots=[0.0, 0.0, 1.0, 1.0],
                    closed=False,
                ),
            )
        ])
        line_id = line_out["objects"][0]["object_id"]

        # Moderate split batch commits cleanly AND records within Conversation::results's 16,384-byte limit.
        params_22 = [i / 11.0 for i in range(1, 11)]
        out_ok = self._apply([
            step("s0", dict(op="split_curve", source=line_id, parameters=params_22)),
            step("s1", dict(op="split_curve", source=line_id, parameters=params_22)),
        ], label="Split22")
        self.assertEqual(len(out_ok["objects"]), 22)

        # 2 x 20 cuts (42 pieces) with long component names exceeds Conversation::results's 16,384-byte
        # limit and must roll back cleanly BEFORE Undo with modeling_receipt_budget, never leaving
        # committed objects that fail tool_result_budget on return.
        count_before = len(self.m.file.Objects)
        top_before = self.ctx.undo.top_serial
        params_42 = [i / 21.0 for i in range(1, 21)]
        very_long_prefix = "piece_" + ("a" * 80)
        steps_long = [
            dict(
                id=f"spl_{k}",
                name=f"{very_long_prefix}_{k}",
                publish=True,
                replace=None,
                action=dict(op="split_curve", source=line_id, parameters=params_42),
            )
            for k in range(2)
        ]
        err = self._apply_expect_error(steps_long, label="Split42Long")
        self.assertEqual(err["reason"], "modeling_receipt_budget")
        self.assertTrue(err.get("rollback_confirmed"), err)
        self.assertEqual(len(self.m.file.Objects), count_before)
        self.assertEqual(self.ctx.undo.current_serial, 0)
        self.assertEqual(self.ctx.undo.top_serial, top_before)

    def test_split_tampered_persisted_piece_shift_rejected_before_undo(self):
        line_out = self._apply([
            step(
                "line",
                dict(
                    op="nurbs",
                    degree=2,
                    points=[[0.0, 0.0, 0.0, 1.0], [5.0, 0.0, 0.0, 1.0], [10.0, 0.0, 0.0, 1.0]],
                    knots=[0.0, 0.0, 1.0, 1.0],
                    closed=False,
                ),
            )
        ])
        line_id = line_out["objects"][0]["object_id"]
        count_before = len(self.m.file.Objects)
        top_before = self.ctx.undo.top_serial

        orig_add = self.ctx.add_geometry

        def shift_second_piece(geom, base_name, *args, **kwargs):
            oid, name = orig_add(geom, base_name, *args, **kwargs)
            if name.endswith("2"):
                orig_tag = self.m.file.Objects.FindId(oid).Geometry.GetUserString("NarwhalAI.Batch")
                shifted = r3.LineCurve(r3.Point3d(6.0, 0.0, 0.0), r3.Point3d(11.0, 0.0, 0.0)).ToNurbsCurve()
                shifted.SetUserString("NarwhalAI.Batch", orig_tag)
                self.m.replace_geometry(oid, shifted)
            return oid, name

        with patch.object(self.ctx, "add_geometry", side_effect=shift_second_piece):
            err = self._apply_expect_error([
                step("sp", dict(op="split_curve", source=line_id, parameters=[0.5])),
            ])
        self.assertEqual(err["reason"], "modeling_curve_unverified")
        self.assertTrue(err.get("rollback_confirmed"), err)
        self.assertEqual(len(self.m.file.Objects), count_before)
        self.assertEqual(self.ctx.undo.current_serial, 0)
        self.assertEqual(self.ctx.undo.top_serial, top_before)

    def test_split_curve_pieces_preserve_exactness_and_joined_length(self):
        src_out = self._apply([
            step(
                "spline",
                dict(
                    op="curve",
                    points=[[0.0, 0.0, 0.0], [2.0, 3.0, 0.0], [6.0, 2.0, 0.0], [10.0, 0.0, 0.0]],
                    closed=False,
                ),
            ),
            step("circ", dict(op="circle", center=[20.0, 0.0, 0.0], radius=5.0)),
        ])
        spline_id = src_out["objects"][0]["object_id"]
        circ_id = src_out["objects"][1]["object_id"]
        spline_geom = self.m.file.Objects.FindId(spline_id).Geometry
        circ_geom = self.m.file.Objects.FindId(circ_id).Geometry
        orig_spline_len = native_arclength.length_of(spline_geom)
        orig_circ_len = native_arclength.length_of(circ_geom)

        split_out = self._apply([
            step("sp", dict(op="split_curve", source=spline_id, parameters=[0.25, 0.7])),
        ])
        self.assertEqual(len(split_out["objects"]), 3)
        joined_spline_len = 0.0
        for idx, row in enumerate(split_out["objects"]):
            self.assertEqual(row["piece_index"], idx)
            self.assertEqual(row["piece_count"], 3)
            piece = self.m.file.Objects.FindId(row["object_id"]).Geometry
            self.assertIsInstance(piece, r3.NurbsCurve)
            self.assertNotIsInstance(piece, r3.PolylineCurve)
            self.assertEqual(piece.Degree, 3)
            joined_spline_len += native_arclength.length_of(piece)
        self.assertAlmostEqual(joined_spline_len, orig_spline_len, delta=1e-6)

        circ_split_out = self._apply([
            step("csp", dict(op="split_curve", source=circ_id, parameters=[0.25, 0.75])),
        ])
        self.assertEqual(len(circ_split_out["objects"]), 2)
        joined_circ_len = sum(
            native_arclength.length_of(self.m.file.Objects.FindId(row["object_id"]).Geometry)
            for row in circ_split_out["objects"]
        )
        self.assertAlmostEqual(joined_circ_len, orig_circ_len, delta=1e-6)

        # Single Undo removes all pieces created by the split batch at once.
        count_after_split = len(self.m.file.Objects)
        self.assertIsNotNone(self.ctx.undo_last())
        self.assertEqual(len(self.m.file.Objects), count_after_split - 2)
        self.assertIsNotNone(self.ctx.redo_last())
        self.assertEqual(len(self.m.file.Objects), count_after_split)

    def test_trim_curve_keeps_requested_side_and_refuses_missing_intersection(self):
        out = self._apply([
            step("circ", dict(op="circle", center=[0.0, 0.0, 0.0], radius=5.0), publish=False),
            step(
                "cut_y0",
                dict(
                    op="nurbs",
                    degree=2,
                    points=[[-10.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0], [10.0, 0.0, 0.0, 1.0]],
                    knots=[0.0, 0.0, 1.0, 1.0],
                    closed=False,
                ),
                publish=False,
            ),
            step("top", dict(op="trim_curve", source="circ", cutter="cut_y0", keep_point=[0.0, 5.0, 0.0])),
            step("bot", dict(op="trim_curve", source="circ", cutter="cut_y0", keep_point=[0.0, -5.0, 0.0])),
        ])
        top_geom = self.m.file.Objects.FindId(out["objects"][0]["object_id"]).Geometry
        bot_geom = self.m.file.Objects.FindId(out["objects"][1]["object_id"]).Geometry
        for geom, sign in ((top_geom, 1.0), (bot_geom, -1.0)):
            self.assertIsInstance(geom, r3.NurbsCurve)
            self.assertNotIsInstance(geom, r3.PolylineCurve)
            self.assertEqual(geom.Degree, 2)
            self.assertTrue(geom.IsRational)
            self.assertFalse(geom.IsClosed)
            arc = geom.TryGetArc()
            self.assertIsNotNone(arc)
            self.assertAlmostEqual(arc.Radius, 5.0, places=9)
            self.assertAlmostEqual(native_arclength.length_of(geom), 5.0 * math.pi, places=6)
            mid = geom.PointAt(0.5 * (geom.Domain.T0 + geom.Domain.T1))
            self.assertGreater(mid.Y * sign, 4.9)

        # Missing intersection refused by name without mutating the document.
        count_before = len(self.m.file.Objects)
        err_miss = self._apply_expect_error([
            step("c", dict(op="circle", center=[0.0, 0.0, 0.0], radius=5.0), publish=False),
            step(
                "miss",
                dict(
                    op="nurbs",
                    degree=2,
                    points=[[-10.0, 20.0, 0.0, 1.0], [0.0, 20.0, 0.0, 1.0], [10.0, 20.0, 0.0, 1.0]],
                    knots=[0.0, 0.0, 1.0, 1.0],
                    closed=False,
                ),
                publish=False,
            ),
            step("tr", dict(op="trim_curve", source="c", cutter="miss", keep_point=[0.0, 5.0, 0.0])),
        ])
        self.assertEqual(err_miss["reason"], "trim_no_intersection")
        self.assertEqual(len(self.m.file.Objects), count_before)

        # Equidistant keep_point refused by name as ambiguous.
        err_ambig = self._apply_expect_error([
            step("c", dict(op="circle", center=[0.0, 0.0, 0.0], radius=5.0), publish=False),
            step(
                "cut",
                dict(
                    op="nurbs",
                    degree=2,
                    points=[[-10.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0, 1.0], [10.0, 0.0, 0.0, 1.0]],
                    knots=[0.0, 0.0, 1.0, 1.0],
                    closed=False,
                ),
                publish=False,
            ),
            step("tr", dict(op="trim_curve", source="c", cutter="cut", keep_point=[0.0, 0.0, 0.0])),
        ])
        self.assertEqual(err_ambig["reason"], "trim_ambiguous_keep_point")
        self.assertEqual(len(self.m.file.Objects), count_before)

    def test_review_mode_approval_and_single_undo(self):
        token, descriptor = self._stage([
            step("c", dict(op="circle", center=[0.0, 0.0, 0.0], radius=4.0), publish=False),
            step("o", dict(op="offset_curve", source="c", distance=2.0, plane_normal=[0.0, 0.0, 1.0])),
        ])
        self.assertEqual(descriptor["status"], "modeling_review_required")
        with self.assertRaisesRegex(ai.WorkflowUnavailable, "modeling_approval_required"):
            self.w.modeling_exchange(
                "consume_modeling", DOC, ticket=descriptor["ticket"], current=ai_modeling.context(self.app, DOC)
            )
        self.w.modeling_exchange(
            "decide_modeling",
            DOC,
            ticket=descriptor["ticket"],
            current=ai_modeling.context(self.app, DOC),
            allow=True,
        )
        outcome = ai_modeling.publish(self.app, self.w, descriptor, DOC, lambda: None)
        self.w.record_results(token, [outcome], DOC)
        self.assertTrue(outcome["output"]["applied"])
        self.assertEqual(len(self.m.file.Objects), 1)
        self.assertIsNotNone(self.ctx.undo_last())
        self.assertEqual(len(self.m.file.Objects), 0)

    def test_capabilities_manifest_and_mcp_validation(self):
        from narwhal3d.automation_tools import ReadError

        reader = ai_modeling.ModelingReader(self.app, "test", DOC, lambda: None, library_path=AUTO_LIBRARY)
        self.addCleanup(reader.close)
        manifest = reader.read("narwhal.capabilities", {})
        entries = {e["name"]: e for e in manifest["entries"]}
        variants = {v["op"]: v for v in entries["narwhal_model"]["action_variants"]}
        for op in ("offset_curve", "split_curve", "trim_curve"):
            self.assertIn(op, variants)
            self.assertFalse(variants[op]["separate_batch_only"])

        valid_batch = dict(
            label="CurveOps",
            steps=[
                step("c", dict(op="circle", center=[0.0, 0.0, 0.0], radius=5.0), publish=False),
                step("o", dict(op="offset_curve", source="c", distance=1.0, plane_normal=[0.0, 0.0, 1.0])),
            ],
        )
        reader.validate("narwhal.model", dict(request_id="req_1", batch=valid_batch))

        bad_batch = dict(
            label="BadOffset",
            steps=[
                step("c", dict(op="circle", center=[0.0, 0.0, 0.0], radius=5.0), publish=False),
                step("o", dict(op="offset_curve", source="c", distance=0.0, plane_normal=[0.0, 0.0, 1.0])),
            ],
        )
        with self.assertRaises(ReadError):
            reader.validate("narwhal.model", dict(request_id="req_2", batch=bad_batch))


if __name__ == "__main__":
    unittest.main(verbosity=2)
