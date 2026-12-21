"""Command-wiring tests for ArrayPolar partial fill (#465) through its native session (#705).

The step machine, refusals and copy transforms run in ``native/command_core`` (its own
traces are ``native/command_core/tests/array_polar.rs``). Verifies the full ``ArrayPolarCmd``
wiring on an asymmetric L-shaped polyline fixture off the axis:
   partial fill (180 deg, 90 deg), full circle (360 deg), negative fill (-180 deg),
   zero-fill refusal by name, CPlane rotated 90 deg about X (rotation about CPlane Z),
   and single-Undo removal of all copies.

Works identically whether ``rhino3dm`` is installed (Linux CI ``PURE_SUITES``) or absent.
"""
from __future__ import annotations

import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [str(ROOT / "narwhal3d")]
    _pkg.__package__ = "narwhal3d"
    sys.modules["narwhal3d"] = _pkg
else:
    _pkg = sys.modules["narwhal3d"]


def _load_real(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        setattr(_pkg, name, sys.modules[full])
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    setattr(_pkg, name, mod)
    spec.loader.exec_module(mod)
    return mod


ASYMMETRIC_L = (
    (10.0, 0.0, 0.0),
    (13.0, 0.0, 0.0),
    (13.0, 1.0, 0.0),
    (11.0, 1.0, 0.0),
    (11.0, 2.0, 0.0),
    (10.0, 2.0, 0.0),
)


class _StubPoint3d:
    def __init__(self, x=0.0, y=0.0, z=0.0):
        self.X = float(x)
        self.Y = float(y)
        self.Z = float(z)

    def Transform(self, xform):
        x, y, z = self.X, self.Y, self.Z
        self.X = xform.M00 * x + xform.M01 * y + xform.M02 * z + xform.M03
        self.Y = xform.M10 * x + xform.M11 * y + xform.M12 * z + xform.M13
        self.Z = xform.M20 * x + xform.M21 * y + xform.M22 * z + xform.M23


class _StubVector3d:
    def __init__(self, x=0.0, y=0.0, z=0.0):
        self.X = float(x)
        self.Y = float(y)
        self.Z = float(z)


class _StubTransform:
    def __init__(self, diag=1.0):
        d = float(diag)
        for r in range(4):
            for c in range(4):
                setattr(self, f"M{r}{c}", d if r == c else 0.0)
        self.M33 = 1.0

    @classmethod
    def Translation(cls, x, y, z):
        t = cls()
        t.M03, t.M13, t.M23 = float(x), float(y), float(z)
        return t


class _StubPolylineCurve:
    def __init__(self, pts):
        self.points = [_StubPoint3d(*p) for p in pts]

    def Duplicate(self):
        return _StubPolylineCurve([(p.X, p.Y, p.Z) for p in self.points])

    def Transform(self, xform):
        for p in self.points:
            p.Transform(xform)
        return True

    def coords(self):
        return [(p.X, p.Y, p.Z) for p in self.points]


def _rodrigues(pt, center, axis, angle_deg):
    ax, ay, az = axis
    norm = math.sqrt(ax * ax + ay * ay + az * az)
    kx, ky, kz = ax / norm, ay / norm, az / norm
    rad = math.radians(angle_deg)
    c, s = math.cos(rad), math.sin(rad)
    t = 1.0 - c
    vx, vy, vz = pt[0] - center[0], pt[1] - center[1], pt[2] - center[2]
    cx = ky * vz - kz * vy
    cy = kz * vx - kx * vz
    cz = kx * vy - ky * vx
    dot = kx * vx + ky * vy + kz * vz
    return (
        center[0] + vx * c + cx * s + kx * dot * t,
        center[1] + vy * c + cy * s + ky * dot * t,
        center[2] + vz * c + cz * s + kz * dot * t,
    )


def _load_isolated_commands():
    saved = {k: sys.modules.get(k) for k in list(sys.modules)}
    try:
        return _load_isolated_commands_inner()
    finally:
        for k in list(sys.modules):
            if k not in saved:
                sys.modules.pop(k, None)
        for k, v in saved.items():
            if v is not None:
                sys.modules[k] = v


def _load_isolated_commands_inner():
    def _set_mod(name, mod):
        sys.modules[name] = mod
        if name.startswith("narwhal3d."):
            setattr(_pkg, name.split(".", 1)[1], mod)

    r3_stub = types.ModuleType("rhino3dm")
    r3_stub.Point3d = _StubPoint3d
    r3_stub.Vector3d = _StubVector3d
    r3_stub.Transform = _StubTransform
    r3_stub.Curve = _StubPolylineCurve
    r3_stub.Surface = type("Surface", (), {})
    r3_stub.Brep = type("Brep", (), {})
    r3_stub.Extrusion = type("Extrusion", (), {})
    r3_stub.Mesh = type("Mesh", (), {})
    r3_stub.Point = type("Point", (), {})
    r3_stub.SubD = type("SubD", (), {})
    r3_stub.ObjectAttributes = type("ObjectAttributes", (), {})
    r3_stub.Plane = type("Plane", (), {})
    r3_stub.NurbsCurve = type("NurbsCurve", (), {})
    r3_stub.LineCurve = type("LineCurve", (), {})
    r3_stub.ArcCurve = type("ArcCurve", (), {})
    r3_stub.PolyCurve = type("PolyCurve", (), {})
    r3_stub.PolylineCurve = _StubPolylineCurve
    r3_stub.File3dm = type("File3dm", (), {})
    r3_stub.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
    sys.modules["rhino3dm"] = r3_stub

    bridge_stub = types.ModuleType("narwhal3d.bridge")
    bridge_stub.LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight", "Uniform")
    bridge_stub.NonUniformTransformError = type("NonUniformTransformError", (RuntimeError,), {})
    bridge_stub.transform_geometry = lambda geom, xform: (geom.Transform(xform), geom)[1]
    bridge_stub.note_display_changed = lambda _name: None
    bridge_stub.object_by_name = lambda _n: None
    _set_mod("narwhal3d.bridge", bridge_stub)

    for module_name in ("native_document_session", "native_command"):
        spec = importlib.util.spec_from_file_location(
            f"narwhal3d.{module_name}", ROOT / "narwhal3d" / f"{module_name}.py"
        )
        module = importlib.util.module_from_spec(spec)
        _set_mod(f"narwhal3d.{module_name}", module)
        spec.loader.exec_module(module)

    nda_stub = types.ModuleType("narwhal3d.native_document_adapter")
    nda_stub.configured = lambda: False
    _set_mod("narwhal3d.native_document_adapter", nda_stub)

    kernel_stub = types.ModuleType("narwhal3d.kernel")
    kernel_stub.DOCUMENT_FORM_KEY = "narwhal_document_form"
    kernel_stub.MESH_DERIVED = "mesh-derived"
    kernel_stub.representation_of = lambda g: getattr(g, "_representation", None)
    kernel_stub.faceted_in_file = lambda g: bool(getattr(g, "_faceted", False))
    _set_mod("narwhal3d.kernel", kernel_stub)

    for dummy_name in (
        "curve_inputs", "coil", "conics", "catenary", "native_coil", "tween", "handlecurve",
        "nurbs_data", "gumball", "native_extrude_plan", "native_metadata",
        "native_primitive_modes", "native_project", "native_revolve",
        "native_transform_normal", "model", "undo",
        "divide", "project", "trim", "offset", "intersect", "fillet",
        "blend", "curve_bool", "planar_area", "user_text",
        "named_cplanes", "isolate_state", "layer_states",
        "alias_table", "document_clipboard",
        "analysis", "state", "surface_commands", "solid_commands",
        "display_commands", "import_commands", "subd_commands", "mesh_commands",
        "drafting_commands", "render_commands", "annotation_commands",
    ):
        m = types.ModuleType(f"narwhal3d.{dummy_name}")
        if dummy_name == "state":
            m.app_state = types.SimpleNamespace(log=lambda *_a, **_kw: None)
        elif dummy_name == "gumball":
            m.MODES = ()
        elif dummy_name == "model":
            m.NarwhalModel = object
        elif dummy_name == "undo":
            m.UndoStack = object
        elif dummy_name == "user_text":
            m.KEYS = ()
        _set_mod(f"narwhal3d.{dummy_name}", m)

    loaded = {}
    for real_name, rel in (
        ("cplane", "narwhal3d/cplane.py"),
        ("coords", "narwhal3d/coords.py"),
        ("options", "narwhal3d/options.py"),
        ("grid_settings", "narwhal3d/grid_settings.py"),
        ("selection_state", "narwhal3d/selection_state.py"),
        ("osnap", "narwhal3d/osnap.py"),
    ):
        spec = importlib.util.spec_from_file_location(f"narwhal3d.{real_name}", ROOT / rel)
        mod = importlib.util.module_from_spec(spec)
        _set_mod(f"narwhal3d.{real_name}", mod)
        spec.loader.exec_module(mod)
        loaded[real_name] = mod

    spec = importlib.util.spec_from_file_location(
        "narwhal3d.commands", ROOT / "narwhal3d/commands.py"
    )
    commands_mod = importlib.util.module_from_spec(spec)
    _set_mod("narwhal3d.commands", commands_mod)
    spec.loader.exec_module(commands_mod)
    return commands_mod, loaded["cplane"]


class _FakeFileObj:
    def __init__(self, name, geom, oid):
        self.Attributes = types.SimpleNamespace(
            Name=name, Id=oid, LayerIndex=0, RemoveFromAllGroups=lambda: None,
        )
        self.Geometry = geom


class _FakeObjects(list):
    def FindId(self, oid):
        return next((o for o in self if o.Attributes.Id == oid), None)


class _FakeObserver:
    @staticmethod
    def copy_attributes(file, oid, _holder):
        src = file.Objects.FindId(oid)
        return types.SimpleNamespace(
            Name=src.Attributes.Name, Id=oid, LayerIndex=0,
            RemoveFromAllGroups=lambda: None,
        )


class _SnapshotUndo:
    """Minimal snapshot-based Undo matching NarwhalContext + UndoStack record semantics."""

    def __init__(self):
        self.records = []
        self._open = None

    def begin(self, name):
        self._open = [name, None]

    def capture(self, snap):
        if self._open is not None and self._open[1] is None:
            self._open[1] = snap

    def end(self):
        if self._open is not None and self._open[1] is not None:
            self.records.append(tuple(self._open))
        self._open = None

    def undo(self, restore):
        assert self.records, "no undo records"
        name, snap = self.records.pop()
        restore(snap)
        return name


class _FakeModel:
    def __init__(self, objs, object_id_by_name, snapshot, restore):
        self.file = types.SimpleNamespace(Objects=objs, Groups=[])
        self._object_registry = types.SimpleNamespace(observer=_FakeObserver())
        self.object_id_by_name = object_id_by_name
        self.snapshot = snapshot
        self.restore = restore

    def object_registry_revision(self):
        # Advances with every added object, as the real registry does on a capture.
        return {"revision": len(self.file.Objects), "owner": 1}


class _FakeCtx:
    def __init__(self, plane=None):
        self._objs = _FakeObjects()
        self._selected = []
        self._next_id = 1
        self._plane = plane
        self.added = []
        self.undo_stack = _SnapshotUndo()
        self.model = _FakeModel(
            self._objs, self._object_id_by_name, self._snapshot, self._restore
        )

    def _snapshot(self):
        return [(o.Attributes.Name, o.Geometry.Duplicate(), o.Attributes.Id) for o in self._objs]

    def _restore(self, snap):
        self._objs[:] = [_FakeFileObj(n, g.Duplicate(), oid) for n, g, oid in snap]

    def _object_id_by_name(self, name):
        for o in self._objs:
            if o.Attributes.Name.lower() == name.lower():
                return o.Attributes.Id
        return None

    def add(self, name, geom, select=False):
        oid = self._next_id
        self._next_id += 1
        self._objs.append(_FakeFileObj(name, geom, oid))
        if select:
            self._selected.append(name)

    def add_geometry(self, geom, base_name, layer_index=None, attributes=None):
        self.note_change(base_name)
        name = f"{base_name}_{self._next_id}"
        self.add(name, geom, select=False)
        self.added.append(geom)
        return name, name

    def selected_objects(self):
        return [types.SimpleNamespace(name=n) for n in self._selected]

    def select_by_names(self, names):
        self._selected = list(names)
        return names

    def geom_by_name(self, name):
        for o in self._objs:
            if o.Attributes.Name.lower() == (name or "").lower():
                return o.Geometry
        return None

    def object_by_name(self, name):
        return None

    def note_change(self, label=None):
        self.undo_stack.capture(self._snapshot())

    def active_cplane(self):
        return self._plane


def _drive_array_polar(commands_mod, ctx, inputs):
    cmd = commands_mod.ArrayPolarCmd()
    ctx.undo_stack.begin(cmd.name)
    try:
        msg, done = cmd.begin(ctx)
        for text in inputs:
            if done:
                break
            msg, done = cmd.feed(text, ctx)
        return cmd, msg, done
    finally:
        ctx.undo_stack.end()


class TestArrayPolarCmdPartialFill(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.commands, cls.cplane = _load_isolated_commands()

    def test_native_protocol_is_source_bound(self):
        self.assertEqual(Path(self.commands.native_command.__file__).resolve(),
                         (ROOT / "narwhal3d/native_command.py").resolve())
        self.assertEqual(self.commands.ScaleCmd._native_effects, (10, 11, 13, 14))

    def _assert_pts_close(self, actual, expected, tol=1e-12):
        self.assertEqual(len(actual), len(expected))
        for a, e in zip(actual, expected):
            for k in range(3):
                self.assertLessEqual(
                    abs(a[k] - e[k]), tol,
                    f"vertex mismatch axis {k}: actual={a} expected={e}",
                )

    def test_asymmetric_l_partial_fill_180_90_and_full_360(self):
        for fill_deg, expected_angles in (
            (180.0, [45.0, 90.0, 135.0, 180.0]),
            (90.0, [22.5, 45.0, 67.5, 90.0]),
            (360.0, [72.0, 144.0, 216.0, 288.0]),
        ):
            ctx = _FakeCtx(self.cplane.WORLD_TOP)
            ctx.add("L", _StubPolylineCurve(ASYMMETRIC_L), select=True)
            _cmd, msg, done = _drive_array_polar(
                self.commands, ctx, ["0,0,0", "5", str(fill_deg), ""]
            )
            self.assertTrue(done, msg)
            self.assertEqual(len(ctx.added), 4)
            for copy_geom, exp_angle in zip(ctx.added, expected_angles):
                expected_analytic = [
                    _rodrigues(p, (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), exp_angle)
                    for p in ASYMMETRIC_L
                ]
                self._assert_pts_close(copy_geom.coords(), expected_analytic, tol=1e-12)

    def test_negative_fill_reverses_direction_and_zero_fill_refused_by_name(self):
        ctx_neg = _FakeCtx(self.cplane.WORLD_TOP)
        ctx_neg.add("L", _StubPolylineCurve(ASYMMETRIC_L), select=True)
        _cmd, msg, done = _drive_array_polar(
            self.commands, ctx_neg, ["0,0,0", "5", "-180", ""]
        )
        self.assertTrue(done, msg)
        self.assertEqual(len(ctx_neg.added), 4)
        for copy_geom, exp_angle in zip(ctx_neg.added, (-45.0, -90.0, -135.0, -180.0)):
            expected = [
                _rodrigues(p, (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), exp_angle)
                for p in ASYMMETRIC_L
            ]
            self._assert_pts_close(copy_geom.coords(), expected, tol=1e-12)
        # At -90 deg (copy 1), (10,0,0) -> (0,-10,0), opposite sign of +90 deg (0,+10,0)
        self.assertLess(ctx_neg.added[1].coords()[0][1], -9.9)

        for zero_text in ("0", "-0", "1e-13"):
            ctx_zero = _FakeCtx(self.cplane.WORLD_TOP)
            ctx_zero.add("L", _StubPolylineCurve(ASYMMETRIC_L), select=True)
            _cmd, msg, done = _drive_array_polar(
                self.commands, ctx_zero, ["0,0,0", "5", zero_text, ""]
            )
            self.assertTrue(done)
            self.assertIn("ArrayPolar", msg)
            self.assertIn("0", msg)
            self.assertEqual(len(ctx_zero.added), 0)
            self.assertEqual(len(ctx_zero.undo_stack.records), 0)

    def test_cplane_rotated_90_about_x_rotates_about_cplane_z(self):
        # CPlane rotated +90 deg about X: xaxis=(1,0,0), yaxis=(0,0,1) -> zaxis=(0,-1,0)
        plane = self.cplane.CPlane(
            origin=(0.0, 0.0, 0.0),
            xaxis=(1.0, 0.0, 0.0),
            yaxis=(0.0, 0.0, 1.0),
        )
        self.assertEqual(tuple(round(v, 9) + 0.0 for v in plane.zaxis), (0.0, -1.0, 0.0))
        front_l = [(x, 2.0, y) for x, y, _ in ASYMMETRIC_L]
        ctx = _FakeCtx(plane)
        ctx.add("L", _StubPolylineCurve(front_l), select=True)
        _cmd, msg, done = _drive_array_polar(
            self.commands, ctx, ["", "3", "180", ""]
        )
        self.assertTrue(done, msg)
        self.assertEqual(len(ctx.added), 2)
        # Copy 1 (+90 deg about CPlane Z = (0,-1,0)): +X -> +Z, Y=2 invariant
        expected_90 = [_rodrigues(p, (0.0, 0.0, 0.0), (0.0, -1.0, 0.0), 90.0) for p in front_l]
        expected_180 = [_rodrigues(p, (0.0, 0.0, 0.0), (0.0, -1.0, 0.0), 180.0) for p in front_l]
        self._assert_pts_close(ctx.added[0].coords(), expected_90, tol=1e-12)
        self._assert_pts_close(ctx.added[1].coords(), expected_180, tol=1e-12)
        self._assert_pts_close([ctx.added[0].coords()[0]], [(0.0, 2.0, 10.0)], tol=1e-12)
        self._assert_pts_close([ctx.added[0].coords()[5]], [(-2.0, 2.0, 10.0)], tol=1e-12)
        self._assert_pts_close([ctx.added[1].coords()[0]], [(-10.0, 2.0, 0.0)], tol=1e-12)

    def test_session_answers_feed_the_preview_and_count_retries(self):
        ctx = _FakeCtx(self.cplane.WORLD_TOP)
        ctx.add("L", _StubPolylineCurve(ASYMMETRIC_L), select=True)
        cmd = self.commands.ArrayPolarCmd()
        msg, done = cmd.begin(ctx)
        self.assertFalse(done, msg)
        self.assertTrue(cmd.prompt.startswith("Center of polar array"), cmd.prompt)
        msg, done = cmd.feed("1,2,3", ctx)
        self.assertEqual((msg, done), (None, False))
        for bad, want in (("1", "Number must be bigger than or equal to 2"), ("2.5", None)):
            msg, done = cmd.feed(bad, ctx)
            self.assertEqual((msg or None, done), (want, False), bad)
            self.assertTrue(cmd.prompt.startswith("Number of items"), cmd.prompt)
        cmd.feed("6", ctx)
        # The preview reads the session's answers: objects, centre, count.
        self.assertEqual(cmd.args, [["L"], (1.0, 2.0, 3.0), 6.0])
        self.assertEqual(cmd.step_index, 3)
        preview = _load_real("preview", "narwhal3d/preview.py")
        rows = preview.segments("ArrayPolar", cmd.args, (1, 5, 7), self.cplane.WORLD_TOP)
        self.assertEqual(rows[1], [(1.0, 2.0, 3.0), (1.0, 5.0, 7.0)])
        msg, done = cmd.feed("x", ctx)
        self.assertFalse(done)
        cmd.feed("", ctx)
        msg, done = cmd.feed("go", ctx)
        self.assertEqual((msg, done), ("ArrayPolar: press Enter to accept", False))
        self.assertEqual(len(ctx.added), 0)

    def test_one_undo_removes_every_copy(self):
        ctx = _FakeCtx(self.cplane.WORLD_TOP)
        ctx.add("L", _StubPolylineCurve(ASYMMETRIC_L), select=True)
        _cmd, msg, done = _drive_array_polar(
            self.commands, ctx, ["0,0,0", "5", "180", ""]
        )
        self.assertTrue(done, msg)
        self.assertEqual(len(ctx.model.file.Objects), 5)
        self.assertEqual(len(ctx.undo_stack.records), 1)
        self.assertEqual(ctx.undo_stack.records[0][0], "ArrayPolar")

        undone = ctx.undo_stack.undo(ctx.model.restore)
        self.assertEqual(undone, "ArrayPolar")
        self.assertEqual(len(ctx.model.file.Objects), 1)
        self.assertEqual(ctx.model.file.Objects[0].Attributes.Name, "L")
        self._assert_pts_close(ctx.model.file.Objects[0].Geometry.coords(), list(ASYMMETRIC_L))

    def test_native_preview_ctypes_route_and_zero_document_mutation(self):
        native_preview = _load_real("native_preview", "narwhal3d/native_preview.py")
        preview = _load_real("preview", "narwhal3d/preview.py")
        ctx = _FakeCtx(self.cplane.WORLD_TOP)
        ctx.add("L", _StubPolylineCurve(ASYMMETRIC_L), select=True)
        before_calls = native_preview._native_calls
        rows = preview.segments("ArrayPolar", [["L"], (1, 2, 3), 6], (1, 5, 7), self.cplane.WORLD_TOP)
        self.assertEqual(native_preview._native_calls, before_calls + 1)
        self.assertEqual([len(r) for r in rows], [65, 2])
        self.assertEqual(rows[0][0], (6.0, 2.0, 3.0))
        self.assertEqual(rows[1], [(1.0, 2.0, 3.0), (1.0, 5.0, 7.0)])
        self.assertIsNone(preview.last_preview_refusal())

        # Ordinary empty stage returns [] with no refusal diagnostic.
        self.assertEqual(preview.segments("ArrayPolar", [["L"], (1, 2, 3)], (1, 5, 7), self.cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())
        self.assertEqual(len(ctx.model.file.Objects), 1)
        self.assertEqual(len(ctx.undo_stack.records), 0)

        # Direct wrapper raises NativePreviewError on missing library and malformed reply.
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "missing-arraypolar-preview-lib")):
            with self.assertRaises(native_preview.NativePreviewError):
                native_preview.arraypolar([["L"], (1, 2, 3), 6], (1, 5, 7), self.cplane.WORLD_TOP, 64)
            # Production dispatcher segments() preserves command safety (returns [])
            # while surfacing a named refusal/warning distinguishable from an empty stage.
            with self.assertLogs("narwhal3d.preview", level="WARNING") as logs:
                out = preview.segments("ArrayPolar", [["L"], (1, 2, 3), 6], (1, 5, 7), self.cplane.WORLD_TOP)
            self.assertEqual(out, [])
            refusal = preview.last_preview_refusal()
            self.assertIsNotNone(refusal)
            self.assertIn("NativePreviewError", refusal)
            self.assertIn("missing or stale", refusal)
            self.assertTrue(any("NativePreviewError" in msg for msg in logs.output))

        # Subsequent ordinary empty stage clears the previous refusal.
        self.assertEqual(preview.segments("ArrayPolar", [["L"], (1, 2, 3)], (1, 5, 7), self.cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())

        def _fake_excess_rows(*cb_args):
            meta = cb_args[-1]._obj
            meta.values, meta.rows = 6, 64
            return -3
        with patch.object(native_preview, "_bind", return_value=_fake_excess_rows):
            with self.assertRaises(native_preview.NativePreviewError):
                native_preview.arraypolar([["L"], (1, 2, 3), 6], (1, 5, 7), self.cplane.WORLD_TOP, 64)
            with self.assertLogs("narwhal3d.preview", level="WARNING") as logs:
                out = preview.segments("ArrayPolar", [["L"], (1, 2, 3), 6], (1, 5, 7), self.cplane.WORLD_TOP)
            self.assertEqual(out, [])
            refusal = preview.last_preview_refusal()
            self.assertIsNotNone(refusal)
            self.assertIn("NativePreviewError", refusal)
            self.assertIn("invalid size metadata", refusal)
            self.assertTrue(any("NativePreviewError" in msg for msg in logs.output))

        # Subsequent successful call clears the previous refusal.
        ok_rows = preview.segments("ArrayPolar", [["L"], (1, 2, 3), 6], (1, 5, 7), self.cplane.WORLD_TOP)
        self.assertEqual([len(r) for r in ok_rows], [65, 2])
        self.assertIsNone(preview.last_preview_refusal())



class TestArrayLinearCmd(unittest.TestCase):
    """`ArrayLinear` host glue: copies at command_core's offsets, one Undo, preview, cancel."""

    @classmethod
    def setUpClass(cls):
        cls.commands, cls.cplane = _load_isolated_commands()

    def _run(self, inputs):
        ctx = _FakeCtx(self.cplane.WORLD_TOP)
        ctx.add("L", _StubPolylineCurve(ASYMMETRIC_L), select=True)
        cmd = self.commands.LinearArrayCmd()
        ctx.undo_stack.begin(cmd.name)
        try:
            msg, done = cmd.begin(ctx)
            for text in inputs:
                msg, done = cmd.feed(text, ctx)
        finally:
            ctx.undo_stack.end()
        return ctx, cmd, msg, done

    def test_copies_one_undo_and_registry(self):
        self.assertIsInstance(self.commands.COMMANDS["arraylinear"], self.commands.LinearArrayCmd)
        ctx, cmd, msg, done = self._run(["4", "0,0,0", "3.011,-1,0"])
        self.assertEqual((msg, done), ("Created 3 array element(s)", True))
        for k, copy in enumerate(ctx.added, 1):
            want = [(x + 3.011 * k, y - k, z) for x, y, z in ASYMMETRIC_L]
            for a, e in zip(copy.coords(), want):
                self.assertTrue(all(abs(a[i] - e[i]) <= 1e-12 for i in range(3)), (a, e))
        self.assertEqual(len(ctx.added), 3)
        self.assertEqual([r[0] for r in ctx.undo_stack.records], ["ArrayLinear"])
        ctx.undo_stack.undo(ctx.model.restore)
        self.assertEqual([o.Attributes.Name for o in ctx.model.file.Objects], ["L"])

    def test_preview_follows_the_session_and_cancel_changes_nothing(self):
        ctx, cmd, msg, done = self._run(["3", "1,0,0"])
        self.assertFalse(done, msg)
        self.assertEqual(cmd.args, [["L"], 3.0, (1.0, 0.0, 0.0)])
        self.assertEqual(cmd.steps[cmd.step_index][1], self.commands.POINT)
        self.assertTrue(cmd.prompt.startswith("Second reference point ( Number=3"), cmd.prompt)
        preview = _load_real("preview", "narwhal3d/preview.py")
        wire = [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]
        with patch.object(preview, "_object_wires", return_value=[wire]):
            rows = preview.segments("ArrayLinear", cmd.args, (1, 2, 0), self.cplane.WORLD_TOP,
                                    resolve=ctx.geom_by_name, cmd=cmd)
        self.assertEqual(sorted(map(tuple, rows)), [((0.0, 2.0, 0.0), (1.0, 2.0, 0.0)),
                                                    ((0.0, 4.0, 0.0), (1.0, 4.0, 0.0))])
        msg, done = cmd.feed("", ctx)          # Enter at a reference point cancels
        self.assertEqual((msg, done), ("ArrayLinear cancelled", True))
        self.assertEqual((len(ctx.added), ctx.undo_stack.records), (0, []))


if __name__ == "__main__":
    unittest.main(verbosity=2)
