"""Unit, C ABI, command-flow, Undo, and exact-kernel tests for Revolve options (#52).

Standalone Rust/DLL and mocked ``RevolveCmd`` tests run on all platforms
(including Windows hosts without ``rhino3dm``/OCCT). Full ``NarwhalModel`` +
OCCT closed-form geometry and Undo tests run when ``rhino3dm`` and OCCT are
available in the active Python environment.
"""
from __future__ import annotations

import ctypes
import importlib.util
import logging
import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg

from narwhal3d import native_revolve  # noqa: E402

try:
    import rhino3dm as _real_r3
    _HAVE_RHINO3DM = True
except ImportError:
    _real_r3 = None
    _HAVE_RHINO3DM = False


def _load_pkg_module(name: str, rel: str):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


def _install_stub_r3():
    stub = types.ModuleType("rhino3dm")

    class _Curve:
        def __init__(self, pts):
            self.pts = list(pts)
            self.Domain = types.SimpleNamespace(T0=0.0, T1=1.0)

        def PointAt(self, t):
            p = self.pts[0] if t <= 0.5 else self.pts[-1]
            return types.SimpleNamespace(X=p[0], Y=p[1], Z=p[2])

        def Encode(self):
            return repr(self.pts).encode("utf-8")

    class _Brep:
        def __init__(self, recipe):
            self.recipe = recipe

        def Encode(self):
            return repr(self.recipe).encode("utf-8")

    class _DummyMeta(type):
        def __getattr__(cls, _name):
            return _Dummy()

    class _Dummy(metaclass=_DummyMeta):
        def __init__(self, *args, **kwargs):
            pass

        def __getattr__(self, _name):
            return _Dummy()

    stub.Curve = _Curve
    stub.Brep = _Brep
    for attr in (
        "Point3d", "Vector3d", "Line", "Circle", "Arc", "NurbsCurve", "Point",
        "Extrusion", "SubD", "Mesh", "NurbsSurface", "PolyCurve", "LineCurve",
        "ArcCurve", "PolylineCurve", "Plane", "BoundingBox", "Transform",
        "File3dm", "ObjectAttributes", "Interval",
    ):
        setattr(stub, attr, _Dummy)
    stub.__getattr__ = lambda _name: _Dummy
    return stub


class _StubModel:
    """Minimal snapshot-compatible model for headless Windows command tests."""

    def __init__(self):
        self.objects = {}
        self._next = 1
        self.current_layer_index = 0

    def add_object(self, geom, name, layer_index=None):
        oid = f"id-{self._next}"
        self._next += 1
        self.objects[oid] = {"name": name, "geom": geom, "layer": layer_index or 0}
        return oid, None

    def object_id_by_name(self, name):
        low = (name or "").lower()
        for oid, row in self.objects.items():
            if row["name"].lower() == low:
                return oid
        return None

    def remove_object(self, oid):
        return self.objects.pop(oid, None) is not None

    def snapshot(self):
        return {oid: dict(row) for oid, row in self.objects.items()}

    def restore(self, snap):
        self.objects = {oid: dict(row) for oid, row in snap.items()}

    def validate_restore(self, _snap):
        return True

    def register_blender_object(self, _oid, _name):
        pass

    def _mirror_event(self, _name):
        pass


class _StubUndoStack:
    """Minimal single-step UndoStack double for headless Windows command tests."""

    def __init__(self):
        self.enabled = True
        self._open = None
        self._undo = []
        self._redo = []

    @property
    def recording(self):
        return self._open is not None

    @property
    def captured(self):
        return self._open is not None and self._open["before"] is not None

    def begin(self, name):
        if self._open is not None:
            self._open["depth"] += 1
            return False
        self._open = {"name": name, "before": None, "depth": 1}
        return True

    def capture(self, snapshot):
        if self._open is None or self._open["before"] is not None:
            return False
        self._open["before"] = snapshot
        return True

    def end(self):
        if self._open is None:
            return False
        self._open["depth"] -= 1
        if self._open["depth"] > 0:
            return False
        rec = self._open
        self._open = None
        if rec["before"] is None:
            return False
        self._undo.append(types.SimpleNamespace(name=rec["name"], before=rec["before"]))
        self._redo.clear()
        return True

    def abandon(self):
        self._open = None

    def undo(self, current_snapshot, *, restore):
        if not self._undo:
            return None
        rec = self._undo.pop()
        self._redo.append(types.SimpleNamespace(name=rec.name, before=current_snapshot))
        restore(rec.before)
        return rec

    def redo(self, current_snapshot, *, restore):
        if not self._redo:
            return None
        rec = self._redo.pop()
        self._undo.append(types.SimpleNamespace(name=rec.name, before=current_snapshot))
        restore(rec.before)
        return rec

    def undo_names(self):
        return [rec.name for rec in self._undo]


class _StubCtx:
    """Minimal NarwhalContext compatible with RevolveCmd and single-step Undo."""

    def __init__(self, plane):
        self.model = _StubModel()
        self.undo = _StubUndoStack()
        self.counters = {}
        self.selected = []
        self.plane = plane
        self.added = []

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, name=None):
        if not self.undo.enabled:
            return False
        if self.undo.recording and self.undo.captured:
            return False
        implicit = not self.undo.recording
        if implicit:
            self.undo.begin(name or "Change")
        captured = self.undo.capture(self.model.snapshot())
        if implicit:
            self.undo.end()
        return captured

    def undo_last(self):
        rec = self.undo.undo(self.model.snapshot(), restore=self.model.restore)
        return rec.name if rec is not None else None

    def redo_last(self):
        rec = self.undo.redo(self.model.snapshot(), restore=self.model.restore)
        return rec.name if rec is not None else None

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return [types.SimpleNamespace(name=n) for n in self.selected]

    def object_by_name(self, _name):
        return None

    def geom_by_name(self, name):
        oid = self.model.object_id_by_name(name)
        return self.model.objects[oid]["geom"] if oid is not None else None

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        n = self.counters.get(base_name, 0) + 1
        self.counters[base_name] = n
        display_name = f"{base_name}{n}"
        oid, _ = self.model.add_object(geom, display_name, layer_index)
        self.added.append(geom)
        return oid, display_name


class RevolveNativeTests(unittest.TestCase):
    def setUp(self):
        native_revolve._reset_for_tests()

    def tearDown(self):
        native_revolve._reset_for_tests()

    def test_validate_options_and_explicit_refusals(self):
        before = native_revolve._native_calls
        native_revolve.validate_options("Surface", False, False)
        native_revolve.validate_options("Surface", True, False)
        self.assertEqual(native_revolve._native_calls, before + 2)

        with self.assertRaisesRegex(ValueError, "Output=SubD is not implemented yet"):
            native_revolve.validate_options("SubD", False, False)
        with self.assertRaisesRegex(ValueError, "Output=SubD is not implemented yet"):
            native_revolve.validate_options("SubD", True, False)
        with self.assertRaisesRegex(ValueError, "Deformable option is not implemented yet"):
            native_revolve.validate_options("Surface", False, True)
        with self.assertRaisesRegex(ValueError, "Deformable option is not implemented yet"):
            native_revolve.validate_options("Surface", True, True)
        with self.assertRaisesRegex(ValueError, "Mesh"):
            native_revolve.validate_options("Mesh", False, False)

    def test_plan_tangent_merges_and_c_abi_sentinels(self):
        tol = math.radians(1.0)
        joins = [
            ((0.0, 0.0, 1.0), (0.0, 0.0, 1.0)),  # exact tangent
            ((0.0, 0.0, 1.0), (1.0, 0.0, 0.0)),  # 90-deg kink
            ((0.0, 0.0, 1.0), (0.0, 0.0, -1.0)),  # 180-deg cusp (not tangent)
        ]
        self.assertEqual(
            native_revolve.plan_tangent_merges(joins, angle_tolerance_rad=tol, split_at_tangents=False),
            [True, False, False],
        )
        self.assertEqual(
            native_revolve.plan_tangent_merges(joins, angle_tolerance_rad=tol, split_at_tangents=True),
            [False, False, False],
        )
        self.assertEqual(
            native_revolve.plan_tangent_merges([], angle_tolerance_rad=tol, split_at_tangents=False),
            [],
        )
        for bad_tol in (-0.1, math.nan, math.inf, 4.0):
            with self.assertRaises(ValueError):
                native_revolve.plan_tangent_merges(joins, angle_tolerance_rad=bad_tol)

        # Raw C ABI contract & sentinel checks.
        native_revolve._bindings()
        plan_fn = native_revolve._cache[4]
        raw_t = (ctypes.c_double * 12)(0, 0, 1, 0, 0, 1, 0, 0, 1, 1, 0, 0)
        out_short = (ctypes.c_uint8 * 1)(77)
        out_len = ctypes.c_size_t(99)
        self.assertEqual(plan_fn(raw_t, 2, tol, 0, out_short, 1, ctypes.byref(out_len)), 1)
        self.assertEqual(out_len.value, 2)
        self.assertEqual(out_short[0], 77)

        out_buf = (ctypes.c_uint8 * 2)(55, 66)
        out_len = ctypes.c_size_t(99)
        self.assertEqual(plan_fn(raw_t, 2, -1.0, 0, out_buf, 2, ctypes.byref(out_len)), 2)
        self.assertEqual(out_len.value, 99)
        self.assertEqual(list(out_buf), [55, 66])
        self.assertEqual(plan_fn(raw_t, 2, tol, 2, out_buf, 2, ctypes.byref(out_len)), -1)
        self.assertEqual(out_len.value, 99)
        self.assertEqual(list(out_buf), [55, 66])

    def test_resolve_angles_defaults_full_circle_and_bounds(self):
        self.assertEqual(native_revolve.resolve_angles(), (0.0, 360.0, 360.0))
        self.assertEqual(
            native_revolve.resolve_angles(full_circle=True), (0.0, 360.0, 360.0)
        )
        self.assertEqual(
            native_revolve.resolve_angles(full_circle=True, start_deg=35.0, revolution_deg=45.0),
            (35.0, 395.0, 360.0),
        )
        self.assertEqual(
            native_revolve.resolve_angles(full_circle=False, start_deg=90.0, revolution_deg=-120.0),
            (90.0, -30.0, -120.0),
        )
        for bad in (0.0, -0.0, 360.001, -360.001, math.nan, math.inf, -math.inf):
            with self.assertRaises(ValueError):
                native_revolve.resolve_angles(revolution_deg=bad)
        for bad_start in (math.nan, math.inf):
            with self.assertRaises(ValueError):
                native_revolve.resolve_angles(start_deg=bad_start, revolution_deg=90.0)

    def test_raw_c_abi_contract_and_sentinels(self):
        native_revolve._bindings()
        lib = native_revolve._cache[3]
        self.assertEqual(lib.narwhal_pure_core_revolve_options_abi(), 1)

        validate_fn = native_revolve._cache[1]
        angles_fn = native_revolve._cache[2]
        self.assertEqual(validate_fn(None, 1, 0, 0), -1)
        self.assertEqual(validate_fn((ctypes.c_uint8 * 7)(*b"Surface"), 7, 2, 0), -1)

        out_angles = (ctypes.c_double * 3)(11.0, 22.0, 33.0)
        out_len = ctypes.c_size_t(99)
        self.assertEqual(angles_fn(0, 0, 0.0, 1, 90.0, out_angles, 2, ctypes.byref(out_len)), 1)
        self.assertEqual(out_len.value, 3)
        self.assertEqual(list(out_angles), [11.0, 22.0, 33.0])

        out_len = ctypes.c_size_t(99)
        self.assertEqual(angles_fn(0, 0, 0.0, 1, 0.0, out_angles, 3, ctypes.byref(out_len)), 2)
        self.assertEqual(out_len.value, 99)
        self.assertEqual(list(out_angles), [11.0, 22.0, 33.0])

    def test_missing_or_empty_env_refuses_without_fallback(self):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_revolve._reset_for_tests()
            with self.assertRaises(native_revolve.NativeRevolveError):
                native_revolve.validate_options("Surface", False, False)
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_revolve.dll")}):
            native_revolve._reset_for_tests()
            with self.assertRaises(native_revolve.NativeRevolveError):
                native_revolve.resolve_angles()

    def test_preview_revolve_native_ctypes_route_and_protocol_guards(self):
        cplane = _load_pkg_module("cplane", "narwhal3d/cplane.py")
        native_preview = _load_pkg_module("native_preview", "narwhal3d/native_preview.py")
        preview = _load_pkg_module("preview", "narwhal3d/preview.py")
        o, e, axis, cursor = (1.0, 2.0, 3.0), (1.0, 4.0, 3.0), (0.0, 1.0, 0.0), (4.0, 9.0, 7.0)
        q, opp = (4.0, 2.0, 7.0), (-2.0, 2.0, -1.0)
        cmd = types.SimpleNamespace(angle_frame=lambda _r, _p: (o, axis, (1.0, 0.0, 0.0)))
        ctx = _StubCtx(cplane.WORLD_TOP)
        ctx.model.add_object(types.SimpleNamespace(pts=[q, (4.0, 4.0, 7.0)]), "Prof")
        before_calls = native_preview._native_calls
        rows = preview.segments(
            "revolve", ["Prof", o, e], cursor, cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd
        )
        self.assertEqual(native_preview._native_calls, before_calls + 1)
        self.assertEqual(len(rows), 3)
        self.assertEqual(rows[0], [o, e])
        self.assertEqual(len(rows[1]), 65)
        for a, b in zip(rows[1][0], q):
            self.assertLessEqual(abs(a - b), 1e-12)
        for a, b in zip(rows[1][32], opp):
            self.assertLessEqual(abs(a - b), 1e-12)
        self.assertEqual(rows[2], [o, q])
        # No-frame, cursor-on-axis, stage 1, and empty stage.
        self.assertEqual(
            preview.segments("revolve", ["Prof", o, e], cursor, cplane.WORLD_TOP, resolve=ctx.geom_by_name),
            [[o, e]],
        )
        self.assertEqual(
            preview.segments("revolve", ["Prof", o, e], (1.0, 9.0, 3.0), cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd),
            [[o, e]],
        )
        self.assertEqual(
            preview.segments("revolve", ["Prof", o], cursor, cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd),
            [[o, cursor]],
        )
        self.assertEqual(
            preview.segments("revolve", ["Prof"], cursor, cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd),
            [],
        )
        # Missing library fails closed without Python fallback.
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_revolve_preview.dll")}):
            with patch.object(native_preview, "_revolve_cache", None):
                with self.assertRaises(native_preview.NativePreviewError):
                    preview.preview_revolve(["Prof", o, e], cursor, cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd)
        # Protocol guards: pass-2 metadata mismatch, non-monotonic offsets, rows==0 with nonzero values.
        def bad_zero_rows(*args):
            meta = ctypes.cast(args[-1], ctypes.POINTER(native_preview.RevolveMetadata)).contents
            meta.rows, meta.values = 0, 6
            return 0
        with patch.object(native_preview, "_revolve_binding", return_value=bad_zero_rows):
            with self.assertRaises(native_preview.NativePreviewError):
                native_preview.revolve([], cursor)

        calls = []
        def bad_pass2_meta(*args):
            meta = ctypes.cast(args[-1], ctypes.POINTER(native_preview.RevolveMetadata)).contents
            calls.append(1)
            if len(calls) == 1:
                meta.rows, meta.values = 1, 6
                return -3
            meta.rows, meta.values = 1, 9
            return 0
        with patch.object(native_preview, "_revolve_binding", return_value=bad_pass2_meta):
            with self.assertRaises(native_preview.NativePreviewError):
                native_preview.revolve([o], cursor)

        calls2 = []
        def bad_offsets(*args):
            meta = ctypes.cast(args[-1], ctypes.POINTER(native_preview.RevolveMetadata)).contents
            calls2.append(1)
            if len(calls2) == 1:
                meta.rows, meta.values = 2, 6
                return -3
            meta.rows, meta.values = 2, 6
            offs = ctypes.cast(args[7], ctypes.POINTER(ctypes.c_size_t))
            offs[0], offs[1], offs[2] = 0, 2, 1
            return 0
        with patch.object(native_preview, "_revolve_binding", return_value=bad_offsets):
            with self.assertRaises(native_preview.NativePreviewError):
                native_preview.revolve([o], cursor)
        # Preview motion and cancel leave document and Undo depth unchanged.
        self.assertEqual(len(ctx.model.objects), 1)
        self.assertEqual(ctx.undo.undo_names(), [])

    def test_segments_surfaces_named_refusal_on_native_preview_error(self):
        cplane = _load_pkg_module("cplane", "narwhal3d/cplane.py")
        native_preview = _load_pkg_module("native_preview", "narwhal3d/native_preview.py")
        preview = _load_pkg_module("preview", "narwhal3d/preview.py")
        o, e, axis, cursor = (1.0, 2.0, 3.0), (1.0, 4.0, 3.0), (0.0, 1.0, 0.0), (4.0, 9.0, 7.0)
        cmd = types.SimpleNamespace(angle_frame=lambda _r, _p: (o, axis, (1.0, 0.0, 0.0)))
        ctx = _StubCtx(cplane.WORLD_TOP)
        ctx.model.add_object(types.SimpleNamespace(pts=[(4.0, 2.0, 7.0), (4.0, 4.0, 7.0)]), "Prof")

        # 1. Missing required native library through production dispatcher preview.segments.
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_revolve_preview.dll")}):
            with patch.object(native_preview, "_revolve_cache", None):
                with self.assertLogs("narwhal3d.preview", level=logging.WARNING) as logs:
                    rows = preview.segments(
                        "revolve", ["Prof", o, e], cursor, cplane.WORLD_TOP,
                        resolve=ctx.geom_by_name, cmd=cmd,
                    )
        self.assertEqual(rows, [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("revolve:", refusal)
        self.assertIn("missing or stale", refusal)
        self.assertTrue(any("missing or stale" in msg for msg in logs.output))

        # 2. Stale/mismatched ABI version through preview.segments.
        stale_lib = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 999)
        with patch.object(native_preview, "_revolve_cache", None), \
                patch.object(native_preview.C, "CDLL", return_value=stale_lib):
            with self.assertLogs("narwhal3d.preview", level=logging.WARNING) as logs:
                rows = preview.segments(
                    "revolve", ["Prof", o, e], cursor, cplane.WORLD_TOP,
                    resolve=ctx.geom_by_name, cmd=cmd,
                )
        self.assertEqual(rows, [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("revolve:", refusal)
        self.assertIn("ABI version mismatch", refusal)
        self.assertTrue(any("ABI version mismatch" in msg for msg in logs.output))

        # 3. Malformed native reply through preview.segments.
        calls = []

        def bad_pass2_meta(*args):
            meta = ctypes.cast(args[-1], ctypes.POINTER(native_preview.RevolveMetadata)).contents
            calls.append(1)
            if len(calls) == 1:
                meta.rows, meta.values = 1, 6
                return -3
            meta.rows, meta.values = 1, 9
            return 0

        with patch.object(native_preview, "_revolve_binding", return_value=bad_pass2_meta):
            with self.assertLogs("narwhal3d.preview", level=logging.WARNING) as logs:
                rows = preview.segments(
                    "revolve", ["Prof", o, e], cursor, cplane.WORLD_TOP,
                    resolve=ctx.geom_by_name, cmd=cmd,
                )
        self.assertEqual(rows, [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("revolve:", refusal)
        self.assertIn("pass-2 metadata mismatch", refusal)
        self.assertTrue(any("pass-2 metadata mismatch" in msg for msg in logs.output))

        # 4. Ordinary empty stage clears the refusal so it is distinguishable from a failure.
        empty_rows = preview.segments(
            "revolve", ["Prof"], cursor, cplane.WORLD_TOP,
            resolve=ctx.geom_by_name, cmd=cmd,
        )
        self.assertEqual(empty_rows, [])
        self.assertIsNone(preview.last_preview_refusal())

        # 5. Subsequent healthy revolve preview also clears the refusal.
        healthy_rows = preview.segments(
            "revolve", ["Prof", o, e], cursor, cplane.WORLD_TOP,
            resolve=ctx.geom_by_name, cmd=cmd,
        )
        self.assertEqual(len(healthy_rows), 3)
        self.assertIsNone(preview.last_preview_refusal())


class RevolveCommandMockTests(unittest.TestCase):
    """Command-level tests for Revolve options, FullCircle, DeleteInput, and Undo."""

    @classmethod
    def setUpClass(cls):
        cls._saved_modules = {}
        cls._stub_r3 = None
        if not _HAVE_RHINO3DM:
            cls._saved_modules["rhino3dm"] = sys.modules.get("rhino3dm")
            cls._stub_r3 = _install_stub_r3()
            sys.modules["rhino3dm"] = cls._stub_r3
        for mod_name in ("cplane", "options", "commands", "bridge"):
            full = f"narwhal3d.{mod_name}"
            cls._saved_modules[full] = sys.modules.get(full)
        cls.cplane = _load_pkg_module("cplane", "narwhal3d/cplane.py")
        cls.options = _load_pkg_module("options", "narwhal3d/options.py")
        cls.commands = _load_pkg_module("commands", "narwhal3d/commands.py")
        cls.bridge = _load_pkg_module("bridge", "narwhal3d/bridge.py")

    @classmethod
    def tearDownClass(cls):
        if not _HAVE_RHINO3DM:
            for key, prev in cls._saved_modules.items():
                if prev is None:
                    sys.modules.pop(key, None)
                else:
                    sys.modules[key] = prev

    def _drive(self, lines, ctx, select=()):
        ctx.selected = list(select)
        cmd = type(self.commands.COMMANDS["revolve"])()
        msg, done = cmd.begin(ctx)
        for line in lines:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return cmd, msg, done

    def _make_line(self, p0, p1):
        if _HAVE_RHINO3DM:
            return self.bridge.make_line(p0, p1)
        return self._stub_r3.Curve([p0, p1])

    def _make_fake_revolve(self, calls):
        def fake_revolve(
            profile,
            axis_p1,
            axis_p2,
            start_deg=0.0,
            end_deg=360.0,
            *,
            split_at_tangents=False,
            angle_tolerance_rad=None,
        ):
            calls.append((axis_p1, axis_p2, start_deg, end_deg, split_at_tangents))
            if _HAVE_RHINO3DM:
                return _real_r3.Brep()
            return self._stub_r3.Brep((axis_p1, axis_p2, start_deg, end_deg, split_at_tangents))

        return fake_revolve

    def test_options_declared_and_keys_assigned(self):
        cmd_cls = self.commands.COMMANDS["revolve"]
        names = [o.name for o in cmd_cls.options]
        self.assertEqual(
            names, ["Output", "DeleteInput", "FullCircle", "SplitAtTangents", "Deformable"]
        )
        keys = self.options.assign_keys(cmd_cls.options)
        self.assertEqual(len(set(keys.values())), 5)

    def test_delete_input_default_no_vs_yes_and_single_undo(self):
        calls = []
        with patch.object(self.bridge, "make_revolve", side_effect=self._make_fake_revolve(calls)):
            ctx = _StubCtx(self.cplane.WORLD_TOP)
            ctx.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            cmd, _msg, done = self._drive(["0,0,0", "0,0,1", "", ""], ctx, select=["Prof"])
            self.assertTrue(done)
            self.assertIsNotNone(ctx.geom_by_name("Prof"))
            self.assertIsNotNone(ctx.geom_by_name("Revolved1"))
            self.assertEqual(calls[-1][2:4], (0.0, 360.0))

            ctx2 = _StubCtx(self.cplane.WORLD_TOP)
            ctx2.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            cmd2, msg2, done2 = self._drive(
                ["DeleteInput=Yes", "0,0,0", "0,0,1", "0", "90"], ctx2, select=["Prof"]
            )
            self.assertTrue(done2, msg2)
            self.assertIsNone(ctx2.geom_by_name("Prof"))
            self.assertIsNotNone(ctx2.geom_by_name("Revolved1"))
            self.assertEqual(calls[-1][2:4], (0.0, 90.0))
            self.assertEqual(ctx2.undo.undo_names(), ["Revolve"])

            # One Undo step restores the input curve and removes the revolved surface.
            self.assertEqual(ctx2.undo_last(), "Revolve")
            self.assertIsNotNone(ctx2.geom_by_name("Prof"))
            self.assertIsNone(ctx2.geom_by_name("Revolved1"))

            # One Redo step restores the revolved surface and removes the input curve.
            self.assertEqual(ctx2.redo_last(), "Revolve")
            self.assertIsNone(ctx2.geom_by_name("Prof"))
            self.assertIsNotNone(ctx2.geom_by_name("Revolved1"))

    def test_full_circle_at_axis_start_and_revolution_prompts(self):
        calls = []
        with patch.object(self.bridge, "make_revolve", side_effect=self._make_fake_revolve(calls)):
            # FullCircle selected before axis is finished commits as soon as axis finishes.
            ctx1 = _StubCtx(self.cplane.WORLD_TOP)
            ctx1.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            cmd1, msg1, done1 = self._drive(["FullCircle", "0,0,0", "0,0,1"], ctx1, select=["Prof"])
            self.assertTrue(done1, msg1)
            self.assertEqual(calls[-1][2:4], (0.0, 360.0))
            self.assertEqual(len(cmd1.args), 5)

            # FullCircle at Start angle <0> commits immediately with (0, 360).
            ctx2 = _StubCtx(self.cplane.WORLD_TOP)
            ctx2.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            cmd2, msg2, done2 = self._drive(["0,0,0", "0,0,1", "FullCircle"], ctx2, select=["Prof"])
            self.assertTrue(done2, msg2)
            self.assertEqual(calls[-1][2:4], (0.0, 360.0))

            # FullCircle at Revolution angle <360> preserves entered Start angle (30 -> 390).
            ctx3 = _StubCtx(self.cplane.WORLD_TOP)
            ctx3.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            cmd3, msg3, done3 = self._drive(
                ["0,0,0", "0,0,1", "30", "FullCircle"], ctx3, select=["Prof"]
            )
            self.assertTrue(done3, msg3)
            self.assertEqual(calls[-1][2:4], (30.0, 390.0))

            # FullCircle + Enter at End of revolve axis uses CPlane Z and commits immediately.
            ctx4 = _StubCtx(self.cplane.WORLD_TOP)
            ctx4.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            cmd4, msg4, done4 = self._drive(["FullCircle", "0,0,0", ""], ctx4, select=["Prof"])
            self.assertTrue(done4, msg4)
            self.assertEqual(calls[-1][:4], ((0.0, 0.0, 0.0), (0.0, 0.0, 1.0), 0.0, 360.0))
            self.assertEqual(calls[-1][4], False)

    def test_bare_option_toggle_and_supported_values(self):
        calls = []
        with patch.object(self.bridge, "make_revolve", side_effect=self._make_fake_revolve(calls)):
            ctx = _StubCtx(self.cplane.WORLD_TOP)
            ctx.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            ctx.selected = ["Prof"]
            cmd = type(self.commands.COMMANDS["revolve"])()
            cmd.begin(ctx)
            msg, done = cmd.feed("Output", ctx)
            self.assertFalse(done)
            self.assertIsNone(msg)
            msg, done = cmd.feed("SubD", ctx)
            self.assertFalse(done)
            self.assertIn("Output=SubD is not implemented yet", msg)
            self.assertEqual(cmd.opt["Output"], "Surface")

            for ok_tok in (
                "Output=Surface",
                "SplitAtTangents=Yes",
                "SplitAtTangents=No",
                "Deformable=No",
                "DeleteInput",
            ):
                omsg, odone = cmd.feed(ok_tok, ctx)
                self.assertFalse(odone, omsg)
                self.assertNotIn("not implemented", omsg or "")
            self.assertTrue(cmd.opt["DeleteInput"])
            self.assertFalse(cmd.opt["SplitAtTangents"])
            msg, done = self._drive_remaining(cmd, ["0,0,0", "0,0,1", "FullCircle"], ctx)
            self.assertTrue(done, msg)
            self.assertIsNone(ctx.geom_by_name("Prof"))
            self.assertEqual(calls[-1][4], False)

    def test_split_at_tangents_yes_forwarded_and_single_undo(self):
        calls = []
        with patch.object(self.bridge, "make_revolve", side_effect=self._make_fake_revolve(calls)):
            ctx = _StubCtx(self.cplane.WORLD_TOP)
            ctx.model.add_object(self._make_line((5, 0, 0), (5, 0, 4)), "Prof")
            _cmd, msg, done = self._drive(
                ["SplitAtTangents=Yes", "0,0,0", "0,0,1", "FullCircle"], ctx, select=["Prof"]
            )
            self.assertTrue(done, msg)
            self.assertEqual(calls[-1][4], True)
            self.assertIsNotNone(ctx.geom_by_name("Revolved1"))
            self.assertEqual(ctx.undo.undo_names(), ["Revolve"])
            self.assertEqual(ctx.undo_last(), "Revolve")
            self.assertIsNone(ctx.geom_by_name("Revolved1"))
            self.assertEqual(ctx.redo_last(), "Revolve")
            self.assertIsNotNone(ctx.geom_by_name("Revolved1"))

    @staticmethod
    def _drive_remaining(cmd, lines, ctx):
        msg, done = None, False
        for line in lines:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return msg, done

    def test_refused_options_leave_document_and_undo_unchanged(self):
        ctx = _StubCtx(self.cplane.WORLD_TOP)
        ctx.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
        cmd = type(self.commands.COMMANDS["revolve"])()
        cmd.begin(ctx)
        for token, expected in (
            ("Output=SubD", "Output=SubD"),
            ("Deformable=Yes", "Deformable"),
        ):
            msg, done = cmd.feed(token, ctx)
            self.assertFalse(done)
            self.assertIn("not implemented yet", msg)
            self.assertIn(expected, msg)
        self.assertEqual(cmd.opt["Output"], "Surface")
        self.assertFalse(cmd.opt["SplitAtTangents"])
        self.assertFalse(cmd.opt["Deformable"])
        self.assertEqual(ctx.undo.undo_names(), [])
        self.assertEqual(len(ctx.model.objects), 1)

        # Direct option mutation before execute() is also refused without side effects.
        for key, bad_val, expected in (
            ("Output", "SubD", "Output=SubD"),
            ("Deformable", True, "Deformable"),
        ):
            bad_cmd = type(self.commands.COMMANDS["revolve"])()
            bad_cmd.begin(ctx)
            bad_cmd.args = ["Prof", (0, 0, 0), (0, 0, 1), 0.0, 90.0]
            bad_cmd.opt[key] = bad_val
            msg, done = bad_cmd.execute(ctx)
            self.assertTrue(done)
            self.assertIn("not implemented yet", msg)
            self.assertIn(expected, msg)
            self.assertEqual(len(ctx.model.objects), 1)

    def test_invalid_revolution_angle_reprompts_without_mutation(self):
        ctx = _StubCtx(self.cplane.WORLD_TOP)
        ctx.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
        cmd, msg, done = self._drive(["0,0,0", "0,0,1", "0", "0"], ctx, select=["Prof"])
        self.assertFalse(done)
        self.assertIn("360", msg)
        self.assertEqual(cmd.step_index, 4)
        msg2, done2 = cmd.feed("400", ctx)
        self.assertFalse(done2)
        self.assertIn("360", msg2)
        self.assertEqual(cmd.step_index, 4)

    def test_delete_input_does_not_delete_on_make_revolve_error(self):
        with patch.object(
            self.bridge, "make_revolve", side_effect=ValueError("Revolve: the two axis points coincide")
        ):
            ctx = _StubCtx(self.cplane.WORLD_TOP)
            ctx.model.add_object(self._make_line((1, 0, 0), (2, 0, 0)), "Prof")
            _cmd, msg, done = self._drive(
                ["DeleteInput=Yes", "0,0,0", "0,0,0", "FullCircle"], ctx, select=["Prof"]
            )
            self.assertTrue(done)
            self.assertIn("coincide", msg)
            self.assertIsNotNone(ctx.geom_by_name("Prof"))
            self.assertIsNone(ctx.geom_by_name("Revolved1"))
            self.assertEqual(ctx.undo.undo_names(), [])


@unittest.skipUnless(_HAVE_RHINO3DM, "exact OCCT/rhino3dm kernel tests require rhino3dm")
class RevolveExactKernelTests(unittest.TestCase):
    """Exact geometry, closed-form area/volume, recipe, and NarwhalModel Undo checks."""

    @classmethod
    def setUpClass(cls):
        cls.cplane = _load_pkg_module("cplane", "narwhal3d/cplane.py")
        cls.bridge = _load_pkg_module("bridge", "narwhal3d/bridge.py")
        cls.model_mod = _load_pkg_module("model", "narwhal3d/model.py")
        cls.commands = _load_pkg_module("commands", "narwhal3d/commands.py")
        from narwhal3d import kernel
        from narwhal3d.kernel import occt_backend as ob

        cls.kernel = kernel
        cls.ob = ob
        if not ob.available():
            raise unittest.SkipTest(f"OCCT unavailable: {ob.unavailable_reason()}")

    def _new_ctx(self):
        m = self.model_mod.NarwhalModel()
        ctx = self.commands.NarwhalContext(m)
        ctx._plane = self.cplane.WORLD_TOP
        ctx.active_cplane = lambda: self.cplane.WORLD_TOP
        ctx.selected_objects = lambda: [
            types.SimpleNamespace(name=n) for n in getattr(ctx, "_sel", ())
        ]
        ctx.object_by_name = lambda _n: None
        return ctx

    def _drive(self, lines, ctx, select=()):
        ctx._sel = list(select)
        cmd = type(self.commands.COMMANDS["revolve"])()
        msg, done = cmd.begin(ctx)
        for line in lines:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return cmd, msg, done

    def test_closed_form_cylinder_and_cone_full_circle(self):
        # Cylinder: line (2,0,0)-(2,0,5) revolved 360 deg via FullCircle -> area 2*pi*r*h.
        ctx = self._new_ctx()
        ctx.model.add_object(self.bridge.make_line((2, 0, 0), (2, 0, 5)), "CylProf", 0)
        cmd, msg, done = self._drive(["0,0,0", "0,0,1", "FullCircle"], ctx, select=["CylProf"])
        self.assertTrue(done, msg)
        cyl = ctx.geom_by_name("Revolved1")
        master = self.kernel.master_of(cyl)
        self.assertIsNotNone(master)
        self.assertEqual(self.ob.face_types(master), {"CYLINDER": 1})
        self.assertFalse(self.ob.is_airtight(master))
        want_area = 2.0 * math.pi * 2.0 * 5.0
        got_area = self.ob.mass_properties(master, solid=False)["area"]
        self.assertLess(abs(got_area - want_area), 1e-9)

        # Cone frustum: line (1,0,0)-(3,0,4) revolved 360 deg via FullCircle.
        ctx2 = self._new_ctx()
        ctx2.model.add_object(self.bridge.make_line((1, 0, 0), (3, 0, 4)), "ConeProf", 0)
        _cmd2, msg2, done2 = self._drive(["0,0,0", "0,0,1", "FullCircle"], ctx2, select=["ConeProf"])
        self.assertTrue(done2, msg2)
        cone = ctx2.geom_by_name("Revolved1")
        cone_master = self.kernel.master_of(cone)
        self.assertIsNotNone(cone_master)
        self.assertEqual(self.ob.face_types(cone_master), {"CONE": 1})
        want_cone_area = math.pi * (1.0 + 3.0) * math.hypot(2.0, 4.0)
        got_cone_area = self.ob.mass_properties(cone_master, solid=False)["area"]
        self.assertLess(abs(got_cone_area - want_cone_area), 1e-9)

    def test_closed_profile_solid_recipe_delete_input_and_single_undo(self):
        ctx = self._new_ctx()
        rect = self.bridge.make_polyline(
            [(1, 0, 0), (3, 0, 0), (3, 0, 5), (1, 0, 5), (1, 0, 0)], degree=1
        )
        ctx.model.add_object(rect, "RingProf", 0)
        cmd, msg, done = self._drive(
            ["DeleteInput=Yes", "0,0,0", "0,0,1", "FullCircle"],
            ctx,
            select=["RingProf"],
        )
        self.assertTrue(done, msg)
        self.assertIsNone(ctx.geom_by_name("RingProf"))
        solid = ctx.geom_by_name("Revolved1")
        self.assertIsNotNone(solid)
        master = self.kernel.master_of(solid)
        self.assertIsNotNone(master)
        self.assertTrue(self.ob.is_airtight(master))
        self.assertEqual(self.ob.face_types(master), {"PLANE": 2, "CYLINDER": 2})
        want_vol = math.pi * (9.0 - 1.0) * 5.0
        self.assertLess(abs(self.ob.volume(master) - want_vol), 1e-9)
        recipe = self.kernel.recipe_of(solid)
        self.assertIsNotNone(recipe)
        self.assertEqual(recipe["kind"], "revolve")

        self.assertEqual(ctx.undo.undo_names(), ["Revolve"])
        self.assertEqual(ctx.undo_last(), "Revolve")
        self.assertIsNotNone(ctx.geom_by_name("RingProf"))
        self.assertIsNone(ctx.geom_by_name("Revolved1"))

        self.assertEqual(ctx.redo_last(), "Revolve")
        self.assertIsNone(ctx.geom_by_name("RingProf"))
        self.assertIsNotNone(ctx.geom_by_name("Revolved1"))

    @staticmethod
    def _make_tangent_fixture():
        # Line (5,0,0)->(5,0,4) joined G1 to quarter arc center (4,0,4) from (5,0,4) to (4,0,5).
        line = _real_r3.LineCurve(_real_r3.Point3d(5, 0, 0), _real_r3.Point3d(5, 0, 4))
        mid = _real_r3.Point3d(4.0 + math.sqrt(0.5), 0.0, 4.0 + math.sqrt(0.5))
        arc_crv = _real_r3.Arc(
            _real_r3.Point3d(5, 0, 4), mid, _real_r3.Point3d(4, 0, 5)
        ).ToNurbsCurve()
        pc = _real_r3.PolyCurve()
        pc.Append(line)
        pc.Append(arc_crv)
        return pc

    @staticmethod
    def _make_kinked_fixture():
        # Line (5,0,0)->(5,0,4) joined at 90-deg kink to quarter arc center (5,0,5) (5,0,4)->(6,0,5).
        line = _real_r3.LineCurve(_real_r3.Point3d(5, 0, 0), _real_r3.Point3d(5, 0, 4))
        mid = _real_r3.Point3d(5.0 + math.sqrt(0.5), 0.0, 5.0 - math.sqrt(0.5))
        arc_crv = _real_r3.Arc(
            _real_r3.Point3d(5, 0, 4), mid, _real_r3.Point3d(6, 0, 5)
        ).ToNurbsCurve()
        pc = _real_r3.PolyCurve()
        pc.Append(line)
        pc.Append(arc_crv)
        return pc

    def test_split_at_tangents_fixture_kink_undo_and_reload(self):
        want_area = 42.0 * math.pi + 4.0 * math.pi * math.pi

        # SplitAtTangents=Yes -> 2 analytic faces {CYLINDER:1, TORUS:1} joined along circular edge.
        ctx_yes = self._new_ctx()
        ctx_yes.model.add_object(self._make_tangent_fixture(), "TanProf", 0)
        _cmd_y, msg_y, done_y = self._drive(
            ["SplitAtTangents=Yes", "0,0,0", "0,0,1", "FullCircle"], ctx_yes, select=["TanProf"]
        )
        self.assertTrue(done_y, msg_y)
        geom_yes = ctx_yes.geom_by_name("Revolved1")
        master_yes = self.kernel.master_of(geom_yes)
        self.assertIsNotNone(master_yes)
        self.assertEqual(self.ob.face_types(master_yes), {"CYLINDER": 1, "TORUS": 1})
        area_yes = self.ob.mass_properties(master_yes, solid=False)["area"]
        self.assertLess(abs(area_yes - want_area) / want_area, 1e-9)
        recipe_yes = self.kernel.recipe_of(geom_yes)
        reloaded_yes = self.ob.from_recipe(recipe_yes)
        self.assertEqual(self.ob.face_types(reloaded_yes), {"CYLINDER": 1, "TORUS": 1})

        # SplitAtTangents=No -> 1 face across the tangent join (no edge at z=4).
        ctx_no = self._new_ctx()
        ctx_no.model.add_object(self._make_tangent_fixture(), "TanProf", 0)
        _cmd_n, msg_n, done_n = self._drive(
            ["SplitAtTangents=No", "0,0,0", "0,0,1", "FullCircle"], ctx_no, select=["TanProf"]
        )
        self.assertTrue(done_n, msg_n)
        geom_no = ctx_no.geom_by_name("Revolved1")
        master_no = self.kernel.master_of(geom_no)
        self.assertIsNotNone(master_no)
        ft_no = self.ob.face_types(master_no)
        self.assertEqual(sum(ft_no.values()), 1)
        self.assertNotIn("PLANE", ft_no)
        _assert_tangent_revolve_geometry_exact(self, master_no)
        recipe_no = self.kernel.recipe_of(geom_no)
        reloaded_no = self.ob.from_recipe(recipe_no)
        self.assertEqual(self.ob.face_types(reloaded_no), ft_no)
        _assert_tangent_revolve_geometry_exact(self, reloaded_no)

        # Undo / Redo in one step.
        self.assertEqual(ctx_no.undo.undo_names(), ["Revolve"])
        self.assertEqual(ctx_no.undo_last(), "Revolve")
        self.assertIsNone(ctx_no.geom_by_name("Revolved1"))
        self.assertEqual(ctx_no.redo_last(), "Revolve")
        self.assertIsNotNone(ctx_no.geom_by_name("Revolved1"))

        # Real .3dm save + reload: the merged face rehydrates from its recipe, exactly.
        import tempfile
        import rhino3dm as r3
        with tempfile.TemporaryDirectory(prefix="revolve-split-") as tmp:
            path = os.path.join(tmp, "split.3dm")
            out = r3.File3dm()
            out.Objects.Add(ctx_no.geom_by_name("Revolved1"), None)
            self.assertTrue(out.Write(path, 8))
            self.kernel.forget_masters()
            back = r3.File3dm.Read(path).Objects[0].Geometry
            self.assertEqual(self.bridge.rehydrate_document([back]), (1, 0))
        master_back = self.kernel.master_of(back)
        self.assertIsNotNone(master_back)
        self.assertEqual(self.ob.face_types(master_back), ft_no)
        _assert_tangent_revolve_geometry_exact(self, master_back)

        # Kinked join keeps an edge at the kink in both modes.
        for tok in ("SplitAtTangents=No", "SplitAtTangents=Yes"):
            ctx_k = self._new_ctx()
            ctx_k.model.add_object(self._make_kinked_fixture(), "KinkProf", 0)
            _ck, mk, dk = self._drive(
                [tok, "0,0,0", "0,0,1", "FullCircle"], ctx_k, select=["KinkProf"]
            )
            self.assertTrue(dk, mk)
            mk_shape = self.kernel.master_of(ctx_k.geom_by_name("Revolved1"))
            self.assertEqual(self.ob.face_types(mk_shape), {"CYLINDER": 1, "TORUS": 1})


def _assert_tangent_revolve_geometry_exact(test_case, shape, tol=1e-12):
    """Verify the merged tangent-fixture SurfaceOfRevolution matches the exact
    line (5,0,0)->(5,0,4) + quarter-arc center (4,0,4) radius 1 to within ``tol``.

    Compares both the basis profile curve and a 2D (angle, profile) surface grid
    directly against the exact analytic cylinder and torus equations rather than
    relying on BRepGProp quadrature of a NURBS-converted SurfaceOfRevolution.
    """
    from OCP.BRepAdaptor import BRepAdaptor_Surface
    from OCP.TopAbs import TopAbs_FACE
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS

    faces = []
    exp = TopExp_Explorer(shape, TopAbs_FACE)
    while exp.More():
        faces.append(TopoDS.Face(exp.Current()))
        exp.Next()
    test_case.assertEqual(len(faces), 1)

    surf = BRepAdaptor_Surface(faces[0])
    test_case.assertEqual(surf.GetType().name, "GeomAbs_SurfaceOfRevolution")

    u0, u1 = surf.FirstUParameter(), surf.LastUParameter()
    v0, v1 = surf.FirstVParameter(), surf.LastVParameter()
    test_case.assertLess(abs((u1 - u0) - 2.0 * math.pi), tol)

    basis = surf.BasisCurve()
    v_samples = [v0 + (v1 - v0) * i / 128.0 for i in range(129)]
    if basis.GetType().name == "GeomAbs_BSplineCurve":
        bs = basis.BSpline()
        for k in range(1, bs.NbKnots() + 1):
            kv = bs.Knot(k)
            if v0 <= kv <= v1:
                v_samples.append(kv)

    # Check basis curve endpoints, join, span coverage, and exact distance to line+arc.
    p_start = basis.Value(v0)
    p_end = basis.Value(v1)
    test_case.assertLess(math.dist((p_start.X(), p_start.Y(), p_start.Z()), (5.0, 0.0, 0.0)), tol)
    test_case.assertLess(math.dist((p_end.X(), p_end.Y(), p_end.Z()), (4.0, 0.0, 5.0)), tol)

    hit_join = False
    has_line_interior = False
    has_arc_interior = False
    for v in v_samples:
        p = basis.Value(v)
        x, y, z = p.X(), p.Y(), p.Z()
        if math.dist((x, y, z), (5.0, 0.0, 4.0)) < tol:
            hit_join = True
        if z <= 4.0 + 1e-9:
            err = math.hypot(x - 5.0, y)
            test_case.assertLess(err, tol, f"basis line err {err:e} at v={v}")
            test_case.assertGreaterEqual(z, -tol)
            if 0.5 < z < 3.5:
                has_line_interior = True
        else:
            err = math.hypot(math.hypot(x - 4.0, z - 4.0) - 1.0, y)
            test_case.assertLess(err, tol, f"basis arc err {err:e} at v={v}")
            test_case.assertGreaterEqual(x, 4.0 - tol)
            test_case.assertLessEqual(x, 5.0 + tol)
            test_case.assertLessEqual(z, 5.0 + tol)
            if 4.1 < z < 4.9:
                has_arc_interior = True
    test_case.assertTrue(hit_join, "merged basis curve did not pass through tangent join (5,0,4)")
    test_case.assertTrue(has_line_interior)
    test_case.assertTrue(has_arc_interior)

    # Check 3D revolved surface grid against exact cylinder (r=5) + torus (R=4, r=1).
    min_z = float("inf")
    max_z = float("-inf")
    grid_v = [v0 + (v1 - v0) * i / 64.0 for i in range(65)]
    if basis.GetType().name == "GeomAbs_BSplineCurve":
        bs = basis.BSpline()
        for k in range(1, bs.NbKnots() + 1):
            kv = bs.Knot(k)
            if v0 <= kv <= v1:
                grid_v.append(kv)
    for ui in range(24):
        u = u0 + (u1 - u0) * ui / 24.0
        for v in grid_v:
            p = surf.Value(u, v)
            x, y, z = p.X(), p.Y(), p.Z()
            min_z = min(min_z, z)
            max_z = max(max_z, z)
            rho = math.hypot(x, y)
            if z <= 4.0 + 1e-9:
                test_case.assertLess(abs(rho - 5.0), tol, f"cylinder rho err at u={u}, v={v}")
                test_case.assertGreaterEqual(z, -tol)
            else:
                torus_err = abs(math.hypot(rho - 4.0, z - 4.0) - 1.0)
                test_case.assertLess(torus_err, tol, f"torus err {torus_err:e} at u={u}, v={v}")
                test_case.assertLessEqual(z, 5.0 + tol)
    test_case.assertLess(abs(min_z - 0.0), tol)
    test_case.assertLess(abs(max_z - 5.0), tol)


def _have_ocp():
    try:
        from OCP.BRepPrimAPI import BRepPrimAPI_MakeRevol  # noqa: F401
        return True
    except ImportError:
        return False


@unittest.skipUnless(_HAVE_RHINO3DM and _have_ocp(), "requires rhino3dm and OCP")
class RevolveSplitAtTangentsOcpRecipeTests(unittest.TestCase):
    """Cross-platform exact OCCT verification of SplitAtTangents profile recipes (#344)."""

    @classmethod
    def setUpClass(cls):
        cls.bridge = _load_pkg_module("bridge", "narwhal3d/bridge.py")

    @staticmethod
    def _wire_from_profile_recipe(profile):
        from OCP.BRepBuilderAPI import (
            BRepBuilderAPI_MakeEdge,
            BRepBuilderAPI_MakePolygon,
            BRepBuilderAPI_MakeWire,
        )
        from OCP.Geom import Geom_BSplineCurve, Geom_Circle, Geom_TrimmedCurve
        from OCP.collections import Array1_double, Array1_gp_Pnt, Array1_int
        from OCP.gp import gp_Ax2, gp_Dir, gp_Pnt

        ctype = profile["ctype"]
        if ctype == "polycurve":
            mw = BRepBuilderAPI_MakeWire()
            for seg in profile["segments"]:
                mw.Add(RevolveSplitAtTangentsOcpRecipeTests._wire_from_profile_recipe(seg))
            return mw.Wire()
        if ctype == "polyline":
            poly = BRepBuilderAPI_MakePolygon()
            for pt in profile["points"]:
                poly.Add(gp_Pnt(*pt))
            return poly.Wire()
        if ctype == "arc":
            ax2 = gp_Ax2(
                gp_Pnt(*profile["center"]),
                gp_Dir(*profile["normal"]),
                gp_Dir(*profile["xaxis"]),
            )
            trimmed = Geom_TrimmedCurve(
                Geom_Circle(ax2, profile["radius"]), profile["start"], profile["end"]
            )
            return BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(trimmed).Edge()).Wire()
        if ctype == "nurbs":
            poles = profile["poles"]
            weights = profile["weights"]
            knots = profile["knots"]
            uniq = []
            for k in knots:
                if not uniq or abs(k - uniq[-1][0]) > 1e-12:
                    uniq.append([float(k), 1])
                else:
                    uniq[-1][1] += 1
            uniq[0][1] += 1
            uniq[-1][1] += 1
            pa = Array1_gp_Pnt(1, len(poles))
            wa = Array1_double(1, len(weights))
            for i, (p, wt) in enumerate(zip(poles, weights), 1):
                pa.SetValue(i, gp_Pnt(*p))
                wa.SetValue(i, wt)
            ka = Array1_double(1, len(uniq))
            ma = Array1_int(1, len(uniq))
            for i, (k, m) in enumerate(uniq, 1):
                ka.SetValue(i, k)
                ma.SetValue(i, m)
            bsc = Geom_BSplineCurve(pa, wa, ka, ma, int(profile["degree"]), False)
            return BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(bsc).Edge()).Wire()
        raise AssertionError(f"unexpected ctype {ctype!r}")

    @classmethod
    def _revolve_and_measure(cls, profile_recipe):
        from OCP.BRepAdaptor import BRepAdaptor_Curve, BRepAdaptor_Surface
        from OCP.BRepGProp import BRepGProp
        from OCP.BRepPrimAPI import BRepPrimAPI_MakeRevol
        from OCP.GProp import GProp_GProps
        from OCP.TopAbs import TopAbs_EDGE, TopAbs_FACE
        from OCP.TopExp import TopExp_Explorer
        from OCP.TopoDS import TopoDS
        from OCP.gp import gp_Ax1, gp_Dir, gp_Pnt

        wire = cls._wire_from_profile_recipe(profile_recipe)
        ax1 = gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 0, 1))
        shape = BRepPrimAPI_MakeRevol(wire, ax1, 2.0 * math.pi, True).Shape()

        faces = {}
        exp = TopExp_Explorer(shape, TopAbs_FACE)
        while exp.More():
            st = BRepAdaptor_Surface(TopoDS.Face(exp.Current())).GetType().name
            short = st.replace("GeomAbs_", "").upper()
            faces[short] = faces.get(short, 0) + 1
            exp.Next()

        circle_edges_z4 = 0
        seen = []
        eexp = TopExp_Explorer(shape, TopAbs_EDGE)
        while eexp.More():
            edge = TopoDS.Edge(eexp.Current())
            if not any(edge.IsSame(prev) for prev in seen):
                seen.append(edge)
                ac = BRepAdaptor_Curve(edge)
                if ac.GetType().name == "GeomAbs_Circle":
                    c = ac.Circle().Location()
                    if abs(c.X()) < 1e-6 and abs(c.Y()) < 1e-6 and abs(c.Z() - 4.0) < 1e-6:
                        circle_edges_z4 += 1
            eexp.Next()

        props = GProp_GProps()
        BRepGProp.SurfaceProperties_s(shape, props, 1e-13)
        return faces, props.Mass(), circle_edges_z4, shape

    def test_tangent_fixture_yes_vs_no_area_and_edges(self):
        # Line (5,0,0)->(5,0,4) joined G1 to quarter arc center (4,0,4) from (5,0,4) to (4,0,5).
        line = _real_r3.LineCurve(_real_r3.Point3d(5, 0, 0), _real_r3.Point3d(5, 0, 4))
        mid = _real_r3.Point3d(4.0 + math.sqrt(0.5), 0.0, 4.0 + math.sqrt(0.5))
        arc_crv = _real_r3.Arc(
            _real_r3.Point3d(5, 0, 4), mid, _real_r3.Point3d(4, 0, 5)
        ).ToNurbsCurve()
        pc = _real_r3.PolyCurve()
        pc.Append(line)
        pc.Append(arc_crv)

        want_area = 42.0 * math.pi + 4.0 * math.pi * math.pi

        # SplitAtTangents=Yes -> polycurve of analytic [polyline, arc] -> {CYLINDER:1, TORUS:1}
        prof_yes = self.bridge._revolve_profile_recipe(pc, split_at_tangents=True)
        self.assertEqual(prof_yes["ctype"], "polycurve")
        self.assertEqual([s["ctype"] for s in prof_yes["segments"]], ["polyline", "arc"])
        faces_yes, area_yes, z4_edges_yes, _shape_yes = self._revolve_and_measure(prof_yes)
        self.assertEqual(faces_yes, {"CYLINDER": 1, "TORUS": 1})
        self.assertEqual(z4_edges_yes, 1)
        self.assertLess(abs(area_yes - want_area) / want_area, 1e-9)

        # SplitAtTangents=No -> merged exact rational NURBS -> 1 face, no edge at z=4
        prof_no = self.bridge._revolve_profile_recipe(pc, split_at_tangents=False)
        self.assertEqual(prof_no["ctype"], "nurbs")
        faces_no, _area_no, z4_edges_no, shape_no = self._revolve_and_measure(prof_no)
        self.assertEqual(faces_no, {"SURFACEOFREVOLUTION": 1})
        self.assertEqual(z4_edges_no, 0)
        _assert_tangent_revolve_geometry_exact(self, shape_no)

    def test_kinked_join_keeps_edge_in_both_modes(self):
        # Line (5,0,0)->(5,0,4) joined at 90-deg kink to quarter arc center (5,0,5) (5,0,4)->(6,0,5).
        line = _real_r3.LineCurve(_real_r3.Point3d(5, 0, 0), _real_r3.Point3d(5, 0, 4))
        mid = _real_r3.Point3d(5.0 + math.sqrt(0.5), 0.0, 5.0 - math.sqrt(0.5))
        arc_crv = _real_r3.Arc(
            _real_r3.Point3d(5, 0, 4), mid, _real_r3.Point3d(6, 0, 5)
        ).ToNurbsCurve()
        pc = _real_r3.PolyCurve()
        pc.Append(line)
        pc.Append(arc_crv)

        for split_flag in (False, True):
            prof = self.bridge._revolve_profile_recipe(pc, split_at_tangents=split_flag)
            self.assertEqual(prof["ctype"], "polycurve")
            self.assertEqual([s["ctype"] for s in prof["segments"]], ["polyline", "arc"])
            faces, _area, z4_edges, _shape = self._revolve_and_measure(prof)
            self.assertEqual(faces, {"CYLINDER": 1, "TORUS": 1})
            self.assertEqual(z4_edges, 1)

    def test_mixed_tangent_and_kink_merges_only_tangent_run(self):
        # Line (5,0,0)->(5,0,4) --G1--> quarter arc (5,0,4)->(4,0,5) --90deg kink--> line (4,0,5)->(4,0,7).
        l1 = _real_r3.LineCurve(_real_r3.Point3d(5, 0, 0), _real_r3.Point3d(5, 0, 4))
        mid = _real_r3.Point3d(4.0 + math.sqrt(0.5), 0.0, 4.0 + math.sqrt(0.5))
        arc_crv = _real_r3.Arc(
            _real_r3.Point3d(5, 0, 4), mid, _real_r3.Point3d(4, 0, 5)
        ).ToNurbsCurve()
        l2 = _real_r3.LineCurve(_real_r3.Point3d(4, 0, 5), _real_r3.Point3d(4, 0, 7))
        pc = _real_r3.PolyCurve()
        pc.Append(l1)
        pc.Append(arc_crv)
        pc.Append(l2)

        prof_no = self.bridge._revolve_profile_recipe(pc, split_at_tangents=False)
        self.assertEqual(prof_no["ctype"], "polycurve")
        self.assertEqual([s["ctype"] for s in prof_no["segments"]], ["nurbs", "polyline"])
        faces_no, _a1, z4_no, _s1 = self._revolve_and_measure(prof_no)
        self.assertEqual(faces_no, {"SURFACEOFREVOLUTION": 1, "CYLINDER": 1})
        self.assertEqual(z4_no, 0)

        prof_yes = self.bridge._revolve_profile_recipe(pc, split_at_tangents=True)
        self.assertEqual(prof_yes["ctype"], "polycurve")
        self.assertEqual([s["ctype"] for s in prof_yes["segments"]], ["polyline", "arc", "polyline"])
        faces_yes, _a2, z4_yes, _s2 = self._revolve_and_measure(prof_yes)
        self.assertEqual(faces_yes, {"CYLINDER": 2, "TORUS": 1})
        self.assertEqual(z4_yes, 1)


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__])
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    sys.exit(0 if result.wasSuccessful() else 1)
