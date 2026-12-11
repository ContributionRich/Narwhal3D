"""Standalone Rust FFI and isolated command-wiring tests for Move Normal and Rotate3D SurfaceNormal (#61).

Verifies:
1. ``narwhal3d.native_transform_normal`` and the C ABI exports in ``narwhal_pure_core``
   (normalization, flip, signed/projected normal displacement, degenerate/non-finite
   refusals, pointer/overlap safety, and fail-closed missing-library behavior).
2. Full command wiring for ``Move Normal`` (including native ``Unsupported`` handoff),
   ``Rotate3D SurfaceNormal`` (including ``UseLastAxis`` reuse, ``Copy=Yes``, and live
   preview), explicit ``SubCrv`` refusal, and single-Undo recording.

Works identically whether ``rhino3dm`` is installed (Linux CI ``PURE_SUITES``) or absent.
"""
from __future__ import annotations

import ctypes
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


native_transform_normal = _load_real(
    "native_transform_normal", "narwhal3d/native_transform_normal.py"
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
    def Translation(cls, dx, dy, dz):
        t = cls(1.0)
        t.M03 = float(dx)
        t.M13 = float(dy)
        t.M23 = float(dz)
        return t

    @classmethod
    def Scale(cls, anchor, factor):
        f = float(factor)
        t = cls(f)
        t.M03 = anchor.X * (1.0 - f)
        t.M13 = anchor.Y * (1.0 - f)
        t.M23 = anchor.Z * (1.0 - f)
        return t


class _StubCurve:
    def __init__(self, p0, p1):
        self.PointAtStart = _StubPoint3d(*p0)
        self.PointAtEnd = _StubPoint3d(*p1)

    def Duplicate(self):
        return _StubCurve(
            (self.PointAtStart.X, self.PointAtStart.Y, self.PointAtStart.Z),
            (self.PointAtEnd.X, self.PointAtEnd.Y, self.PointAtEnd.Z),
        )

    def Transform(self, xform):
        self.PointAtStart.Transform(xform)
        self.PointAtEnd.Transform(xform)
        return True


class _StubSurface:
    def __init__(self, foot_point, normal):
        self._foot = tuple(float(c) for c in foot_point)
        self._normal = tuple(float(c) for c in normal)

    def ToNurbsSurface(self):
        return self

    def NormalAt(self, u, v):
        return _StubVector3d(*self._normal)


class _StubBrepFace:
    def __init__(self, surface, reversed_flag=False):
        self._surface = surface
        self.OrientationIsReversed = bool(reversed_flag)

    def ToNurbsSurface(self):
        return self._surface


class _StubBrep:
    def __init__(self, faces, user_strings=None, representation=None, faceted=False):
        self.Faces = list(faces)
        self._user_strings = dict(user_strings or {})
        self._representation = representation
        self._faceted = bool(faceted)

    def GetUserString(self, key):
        return self._user_strings.get(key)


class _StubSubD:
    pass


class _StubPoint:
    pass


class _StubMesh:
    pass


class _StubClosestPoint:
    def __init__(self, point, distance=0.0):
        self.u = 0.5
        self.v = 0.5
        self.point = tuple(float(c) for c in point)
        self.distance = float(distance)


def _install_isolated_commands(test_case):
    """Load ``narwhal3d.commands`` with isolated stubs and restore sys.modules + pkg attrs."""
    saved_modules = {}
    saved_pkg_attrs = {}
    sentinel = object()

    def _set_mod(full_name, mod):
        if full_name not in saved_modules:
            saved_modules[full_name] = sys.modules.get(full_name, sentinel)
        sys.modules[full_name] = mod
        if full_name.startswith("narwhal3d."):
            attr = full_name.split(".", 1)[1]
            if attr not in saved_pkg_attrs:
                saved_pkg_attrs[attr] = getattr(_pkg, attr, sentinel)
            setattr(_pkg, attr, mod)

    def _restore():
        for full_name, prev in saved_modules.items():
            if prev is sentinel:
                sys.modules.pop(full_name, None)
            else:
                sys.modules[full_name] = prev
        for attr, prev in saved_pkg_attrs.items():
            if prev is sentinel:
                if hasattr(_pkg, attr):
                    delattr(_pkg, attr)
            else:
                setattr(_pkg, attr, prev)

    test_case.addCleanup(_restore)

    # Stub rhino3dm (works identically whether real rhino3dm is installed or not).
    r3_stub = types.ModuleType("rhino3dm")
    r3_stub.Point3d = _StubPoint3d
    r3_stub.Vector3d = _StubVector3d
    r3_stub.Transform = _StubTransform
    r3_stub.Curve = _StubCurve
    r3_stub.SubD = _StubSubD
    r3_stub.Point = _StubPoint
    r3_stub.Mesh = _StubMesh
    r3_stub.Surface = _StubSurface
    r3_stub.Brep = _StubBrep
    r3_stub.GeometryBase = object
    r3_stub.File3dm = object
    r3_stub.Group = object
    r3_stub.Plane = object
    r3_stub.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
    r3_stub.ObjectType = types.SimpleNamespace(AnyObject=0)
    _set_mod("rhino3dm", r3_stub)

    # Minimal stubs for modules commands.py imports at module level.
    bridge_stub = types.ModuleType("narwhal3d.bridge")
    bridge_stub.LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight", "Uniform")
    bridge_stub.NonUniformTransformError = type("NonUniformTransformError", (RuntimeError,), {})
    bridge_stub.transform_geometry = lambda geom, xform: (geom.Transform(xform), geom)[1]
    bridge_stub.note_display_changed = lambda name: None
    _set_mod("narwhal3d.bridge", bridge_stub)

    nearest_stub = types.ModuleType("narwhal3d.nearest")

    def _stub_closest_point_on_surface(surface, point, tolerance=None):
        foot = surface._foot
        dist = math.dist(foot, point)
        return _StubClosestPoint(foot, dist)

    nearest_stub.closest_point_on_surface = _stub_closest_point_on_surface
    _set_mod("narwhal3d.nearest", nearest_stub)

    class _Unsupported(RuntimeError):
        pass

    native_cmd_stub = types.ModuleType("narwhal3d.native_command")
    native_cmd_stub.Unsupported = _Unsupported
    native_cmd_stub.COMMAND_MOVE = 7
    native_cmd_stub.COMMAND_ROTATE = 10
    native_cmd_stub.COMMAND_SCALE = 11
    native_cmd_stub.COMMAND_MIRROR = 12
    native_cmd_stub.COMMAND_LINE = 8
    native_cmd_stub.COMMAND_CIRCLE = 9
    native_cmd_stub.COMMAND_COPY = 13
    native_cmd_stub.COMMAND_POINT = 1
    native_cmd_stub.COMMAND_DELETE = 2
    native_cmd_stub.COMMAND_HIDE = 3
    native_cmd_stub.COMMAND_LOCK = 4
    native_cmd_stub.COMMAND_SHOW = 5
    native_cmd_stub.COMMAND_UNLOCK = 6
    native_cmd_stub.EFFECT_TRANSLATE_OBJECTS = 6
    native_cmd_stub.EFFECT_TRANSFORM_OBJECTS = 8
    native_cmd_stub.EFFECT_COPY_TRANSFORMED = 9
    native_cmd_stub.EFFECT_CREATE_LINE = 10
    native_cmd_stub.EFFECT_CREATE_CIRCLE = 11
    native_cmd_stub.EFFECT_COPY_OBJECTS = 7
    native_cmd_stub.EFFECT_CREATE_POINT = 1
    native_cmd_stub.EFFECT_DELETE_OBJECTS = 2
    native_cmd_stub.EFFECT_HIDE_OBJECTS = 3
    native_cmd_stub.EFFECT_LOCK_OBJECTS = 4
    native_cmd_stub.EFFECT_SHOW_HIDDEN = 5
    native_cmd_stub.EFFECT_UNLOCK_LOCKED = 12
    native_cmd_stub.INPUT_TEXT = 1
    native_cmd_stub.INPUT_POINT = 2
    native_cmd_stub.APPLIED = 1
    native_cmd_stub.PROMPT = 1
    native_cmd_stub.EFFECT = 2
    native_cmd_stub.DONE = 3
    _set_mod("narwhal3d.native_command", native_cmd_stub)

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
        "curve_inputs", "coil", "conics", "catenary", "tween", "handlecurve",
        "nurbs_data", "gumball", "native_metadata", "native_revolve", "model", "undo",
        "divide", "project", "extend", "trim", "offset", "intersect", "fillet",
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
        elif dummy_name == "selection_state":
            m.begin_command = lambda *_a, **_kw: None
        elif dummy_name == "coords":
            m.MODEL_UNIT = "Millimeters"
        elif dummy_name == "gumball":
            m.MODES = ()
        elif dummy_name == "osnap":
            m.MODES = ()
        elif dummy_name == "model":
            m.NarwhalModel = object
        elif dummy_name == "undo":
            m.UndoStack = object
        elif dummy_name == "user_text":
            m.KEYS = ()
        _set_mod(f"narwhal3d.{dummy_name}", m)

    # Load real pure modules needed by commands.py: cplane, coords, options, native_transform_normal.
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

    _set_mod("narwhal3d.native_transform_normal", native_transform_normal)

    # Load real commands.py against these isolated stubs.
    spec = importlib.util.spec_from_file_location(
        "narwhal3d.commands", ROOT / "narwhal3d/commands.py"
    )
    commands_mod = importlib.util.module_from_spec(spec)
    _set_mod("narwhal3d.commands", commands_mod)
    spec.loader.exec_module(commands_mod)
    return commands_mod, r3_stub, native_cmd_stub, nda_stub


class _FakeFileObj:
    def __init__(self, name, geom, oid):
        self.Attributes = types.SimpleNamespace(Name=name, Id=oid)
        self.Geometry = geom


class _FakeObjects(list):
    """The document object table: a list plus ``FindId``, as main's copy path needs."""

    def FindId(self, oid):
        return next((o for o in self if o.Attributes.Id == oid), None)


class _FakeObserver:
    """Stands in for the registry observer's ``copy_attributes`` (complete attributes)."""

    @staticmethod
    def copy_attributes(file, oid, _holder):
        src = file.Objects.FindId(oid)
        return types.SimpleNamespace(
            Name=src.Attributes.Name, Id=oid, LayerIndex=0,
            RemoveFromAllGroups=lambda: None,
        )


class _FakeModel:
    def __init__(self, objs, replace_geometry, object_id_by_name):
        self.file = types.SimpleNamespace(Objects=objs, Groups=[])
        self._object_registry = types.SimpleNamespace(observer=_FakeObserver())
        self.replace_geometry = replace_geometry
        self.object_id_by_name = object_id_by_name

    @staticmethod
    def object_registry_revision():
        return {"revision": 1, "owner": 1}

    @staticmethod
    def snapshot():
        return None


class _FakeCtx:
    def __init__(self):
        self._objs = _FakeObjects()
        self._selected = []
        self._next_id = 1
        self.undo_changes = []
        self.model = _FakeModel(
            self._objs, self._replace_geometry, self._object_id_by_name
        )

    def _replace_geometry(self, oid, new_geom):
        for o in self._objs:
            if o.Attributes.Id == oid:
                o.Geometry = new_geom
                return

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
        name = f"{base_name}_{self._next_id}"
        self.add(name, geom, select=False)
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
        self.undo_changes.append(label)

    def active_cplane(self):
        return None


def _ends(curve):
    a, b = curve.PointAtStart, curve.PointAtEnd
    return [
        (round(a.X, 9) + 0.0, round(a.Y, 9) + 0.0, round(a.Z, 9) + 0.0),
        (round(b.X, 9) + 0.0, round(b.Y, 9) + 0.0, round(b.Z, 9) + 0.0),
    ]


class TransformNormalNativeTests(unittest.TestCase):
    def setUp(self):
        native_transform_normal._reset_for_tests()

    def test_surface_normal_axis_and_flip(self):
        before = native_transform_normal._native_calls
        unit, end = native_transform_normal.surface_normal_axis((1, 2, 3), (0, 3, 4), flip=False)
        self.assertEqual(native_transform_normal._native_calls, before + 1)
        self.assertAlmostEqual(unit[0], 0.0, places=12)
        self.assertAlmostEqual(unit[1], 0.6, places=12)
        self.assertAlmostEqual(unit[2], 0.8, places=12)
        self.assertAlmostEqual(end[0], 1.0, places=12)
        self.assertAlmostEqual(end[1], 2.6, places=12)
        self.assertAlmostEqual(end[2], 3.8, places=12)

        unit_f, end_f = native_transform_normal.surface_normal_axis(
            (1, 2, 3), (0, 3, 4), flip=True
        )
        self.assertAlmostEqual(unit_f[1], -0.6, places=12)
        self.assertAlmostEqual(unit_f[2], -0.8, places=12)
        self.assertAlmostEqual(end_f[1], 1.4, places=12)
        self.assertAlmostEqual(end_f[2], 2.2, places=12)

    def test_displacements_distance_and_point(self):
        d = native_transform_normal.normal_displacement_distance((0, 3, 4), -5.0)
        self.assertEqual(tuple(round(v, 9) + 0.0 for v in d), (0.0, -3.0, -4.0))

        p = native_transform_normal.normal_displacement_to_point(
            (1, 2, 3), (11, 8, 11), (0, 3, 4)
        )
        self.assertEqual(tuple(round(v, 9) + 0.0 for v in p), (0.0, 6.0, 8.0))

    def test_refuses_degenerate_and_non_finite_inputs(self):
        with self.assertRaises(ValueError):
            native_transform_normal.surface_normal_axis((0, 0, 0), (0, 0, 0))
        with self.assertRaises(ValueError):
            native_transform_normal.surface_normal_axis((math.nan, 0, 0), (0, 0, 1))
        with self.assertRaises(ValueError):
            native_transform_normal.normal_displacement_distance((0, 0, 0), 3.0)
        with self.assertRaises(ValueError):
            native_transform_normal.normal_displacement_distance((0, 0, 1), math.inf)
        with self.assertRaises(ValueError):
            native_transform_normal.normal_displacement_to_point(
                (0, 0, 0), (1, 2, math.nan), (0, 0, 1)
            )

    def test_direct_c_abi_pointer_and_overlap_safety(self):
        native_transform_normal._bindings()
        lib = native_transform_normal._cache[2]
        axis_fn = lib.narwhal_pure_core_surface_normal_axis_v1
        dist_fn = lib.narwhal_pure_core_normal_displacement_distance_v1

        origin = (ctypes.c_double * 3)(1.0, 2.0, 3.0)
        raw = (ctypes.c_double * 3)(0.0, 0.0, 2.0)
        out_u = (ctypes.c_double * 3)(7.0, 7.0, 7.0)
        out_e = (ctypes.c_double * 3)(8.0, 8.0, 8.0)

        # Invalid flip flag (>1) fails without writing outputs.
        self.assertEqual(axis_fn(origin, raw, 2, out_u, out_e), -1)
        self.assertEqual(list(out_u), [7.0, 7.0, 7.0])
        self.assertEqual(list(out_e), [8.0, 8.0, 8.0])

        # Overlapping out_u and out_e fails without writing outputs.
        self.assertEqual(axis_fn(origin, raw, 0, out_u, out_u), -1)
        self.assertEqual(list(out_u), [7.0, 7.0, 7.0])

        # Aliasing input and output in displacement fails without writing.
        alias = (ctypes.c_double * 3)(0.0, 2.0, 0.0)
        self.assertEqual(dist_fn(alias, 5.0, alias), -1)
        self.assertEqual(list(alias), [0.0, 2.0, 0.0])

    def test_fails_closed_when_native_library_missing_or_empty(self):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_transform_normal._reset_for_tests()
            with self.assertRaises(native_transform_normal.NativeTransformNormalError):
                native_transform_normal.surface_normal_axis((0, 0, 0), (0, 0, 1))
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "no_such_library.bin")}):
            native_transform_normal._reset_for_tests()
            with self.assertRaises(native_transform_normal.NativeTransformNormalError):
                native_transform_normal.normal_displacement_distance((0, 0, 1), 1.0)


class TransformNormalCommandWiringTests(unittest.TestCase):
    def setUp(self):
        native_transform_normal._reset_for_tests()
        self.commands, self.r3, self.native_cmd, self.nda = _install_isolated_commands(self)

    def _run(self, ctx, cmd, lines):
        cmd.begin(ctx)
        msg, done = None, False
        for line in lines:
            msg, done = cmd.feed(line, ctx)
            if done:
                break
        return cmd, msg, done

    def test_move_normal_typed_distance_and_picked_point(self):
        ctx = _FakeCtx()
        ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        ctx.add("Wall", _StubBrep([_StubBrepFace(_StubSurface((0, 0, 0), (0, 2, 0)), False)]))

        cmd = self.commands.MoveCmd()
        _, msg, done = self._run(ctx, cmd, ["Normal", "Wall", "0,0,0", "3"])
        self.assertTrue(done, msg)
        self.assertEqual(_ends(ctx.geom_by_name("L")), [(1, 3, 0), (2, 3, 0)])
        self.assertEqual(len(ctx.undo_changes), 1)

        # Reversed BrepFace flips the normal to -Y; picked point projects onto -Y.
        ctx2 = _FakeCtx()
        ctx2.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        ctx2.add("WallRev", _StubBrep([_StubBrepFace(_StubSurface((0, 0, 0), (0, 2, 0)), True)]))

        cmd2 = self.commands.MoveCmd()
        cmd2.begin(ctx2)
        cmd2.feed("Normal", ctx2)
        cmd2.feed("WallRev", ctx2)
        cmd2.feed("0,0,0", ctx2)
        # Live preview and axis constraint along -Y
        self.assertEqual(cmd2.axis_constraint(None), ((0.0, 0.0, 0.0), (0.0, -1.0, 0.0)))
        live = cmd2.live_xform((9.0, 4.0, 7.0))
        self.assertIsNotNone(live)
        self.assertEqual((round(live.M03, 9), round(live.M13, 9), round(live.M23, 9)), (0.0, 4.0, 0.0))

        msg2, done2 = cmd2.feed("9,4,7", ctx2)
        self.assertTrue(done2, msg2)
        self.assertEqual(_ends(ctx2.geom_by_name("L")), [(1, 4, 0), (2, 4, 0)])
        self.assertEqual(len(ctx2.undo_changes), 1)

    def test_oblique_multiface_brep_move_normal_and_rotate3d_surface_normal(self):
        # OURS: (#61) Non-axis-aligned, non-origin, multi-face Brep oracle:
        # Face 0 is far away at (10,10,10); Face 1 is closest to (1.5,-1.5,4.0)
        # with foot (1.5, -2.0, 4.0), raw normal (2, -3, 6) (norm 7), reversed=True
        # -> unit normal u = (-2/7, 3/7, -6/7).
        far_face = _StubBrepFace(_StubSurface((10, 10, 10), (0, 0, 1)), False)
        near_face = _StubBrepFace(_StubSurface((1.5, -2.0, 4.0), (2, -3, 6)), True)
        oblique_brep = _StubBrep([far_face, near_face])

        # Move Normal typed distance 7 -> delta = 7 * (-2/7, 3/7, -6/7) = (-2, 3, -6).
        ctx = _FakeCtx()
        ctx.add("L", _StubCurve((1, 2, 3), (4, -1, 5)), select=True)
        ctx.add("Oblique", oblique_brep)
        _, msg, done = self._run(ctx, self.commands.MoveCmd(), ["Normal", "Oblique", "1.5,-1.5,4.0", "7"])
        self.assertTrue(done, msg)
        self.assertEqual(_ends(ctx.geom_by_name("L")), [(-1.0, 5.0, -3.0), (2.0, 2.0, -1.0)])

        # Move Normal picked point (8.5, -6.0, 16.0):
        # diff from foot (1.5,-2,4) is (7, -4, 12) = 2*(2,-3,6) + (3,2,0) where (3,2,0).u = 0.
        # Projection onto u is (4, -6, 12).
        ctx_p = _FakeCtx()
        ctx_p.add("L", _StubCurve((1, 2, 3), (4, -1, 5)), select=True)
        ctx_p.add("Oblique", oblique_brep)
        _, msg_p, done_p = self._run(
            ctx_p, self.commands.MoveCmd(), ["Normal", "Oblique", "1.5,-1.5,4.0", "8.5,-6,16"]
        )
        self.assertTrue(done_p, msg_p)
        self.assertEqual(_ends(ctx_p.geom_by_name("L")), [(5.0, -4.0, 15.0), (8.0, -7.0, 17.0)])

        # Rotate3D SurfaceNormal by 90 deg right-handed about u = (-2/7, 3/7, -6/7)
        # through foot o = (1.5, -2.0, 4.0).
        # Start point p0 = o + (3, 2, 0) = (4.5, 0.0, 4.0) is orthogonal to u.
        # Hand-derived Rodrigues 90 deg: o + (u x (3,2,0))
        # u x (3,2,0) = (12/7, -18/7, -13/7).
        # End point p1 = o + (2, -3, 6) = (3.5, -5.0, 10.0) lies on the axis -> invariant!
        ctx_r = _FakeCtx()
        ctx_r.add("L", _StubCurve((4.5, 0.0, 4.0), (3.5, -5.0, 10.0)), select=True)
        ctx_r.add("Oblique", oblique_brep)
        _, msg_r, done_r = self._run(
            ctx_r, self.commands.Rotate3DCmd(), ["SurfaceNormal", "Oblique", "1.5,-1.5,4.0", "90"]
        )
        self.assertTrue(done_r, msg_r)
        exp0 = (
            round(1.5 + 12.0 / 7.0, 9),
            round(-2.0 - 18.0 / 7.0, 9),
            round(4.0 - 13.0 / 7.0, 9),
        )
        exp1 = (3.5, -5.0, 10.0)
        self.assertEqual(_ends(ctx_r.geom_by_name("L")), [exp0, exp1])

    def test_move_normal_refusals_and_native_handoff(self):
        ctx = _FakeCtx()
        ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)

        # Curve refused as not implemented yet (valid in reference CAD) with zero document changes
        _, msg, done = self._run(ctx, self.commands.MoveCmd(), ["Normal", "L"])
        self.assertTrue(done)
        self.assertEqual(msg, "Move: Normal from a curve is not implemented yet")
        self.assertEqual(_ends(ctx.geom_by_name("L")), [(1, 0, 0), (2, 0, 0)])
        self.assertEqual(ctx.undo_changes, [])

        # SubD refused as not implemented yet; Point and Mesh keep "not a surface" refusal
        ctx.add("MySubD", _StubSubD())
        _, msg_s, done_s = self._run(ctx, self.commands.MoveCmd(), ["Normal", "MySubD"])
        self.assertTrue(done_s)
        self.assertEqual(msg_s, "Move: Normal from a SubD is not implemented yet")
        self.assertEqual(ctx.undo_changes, [])

        for nm, geom in (("PtObj", _StubPoint()), ("MeshObj", _StubMesh())):
            ctx.add(nm, geom)
            _, msg_o, done_o = self._run(ctx, self.commands.MoveCmd(), ["Normal", nm])
            self.assertTrue(done_o)
            self.assertIn(f"{nm} is not a surface", msg_o)
            self.assertEqual(ctx.undo_changes, [])

        # Vertical + Normal refused
        cmd_v = self.commands.MoveCmd()
        _, msg_v, done_v = self._run(ctx, cmd_v, ["Vertical", "Normal"])
        self.assertFalse(done_v)
        self.assertIn("cannot be combined", msg_v)

        # Native MoveCmd hands off Normal on Unsupported and replays cleanly
        ctx_n = _FakeCtx()
        ctx_n.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        ctx_n.add("Wall", _StubSurface((0, 0, 0), (0, 0, 5)))
        closed = []

        class _FakeNativeSession:
            def __init__(self, *_a, **_kw):
                self.first = types.SimpleNamespace(
                    prompt="Point to move from:", transition=1, message=None
                )

            def feed(self, _kind, text, *_a, **_kw):
                if text == "Normal":
                    raise self.native_cmd_err()
                return self.first

            def close(self):
                closed.append(True)

        _FakeNativeSession.native_cmd_err = self.native_cmd.Unsupported
        self.nda.configured = lambda: True
        self.native_cmd.Session = _FakeNativeSession

        cmd_n = self.commands.MoveCmd()
        _, msg_n, done_n = self._run(ctx_n, cmd_n, ["Normal", "Wall", "0,0,0", "2.5"])
        self.assertTrue(done_n, msg_n)
        self.assertEqual(closed, [True])
        self.assertEqual(_ends(ctx_n.geom_by_name("L")), [(1, 0, 2.5), (2, 0, 2.5)])

        # Regression: empty-selection start -> viewport selection -> "" -> "Normal"
        # must not replay "" onto the FROM step (bbox-center) after begin() consumes selection.
        ctx_post = _FakeCtx()
        ctx_post.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=False)
        ctx_post.add("Wall", _StubSurface((0, 0, 0), (0, 0, 5)))
        closed_post = []

        class _FakePostSelectNativeSession:
            def __init__(self, *_a, **_kw):
                self.first = types.SimpleNamespace(
                    prompt="Select objects to move:", transition=1, message=None
                )

            def feed(self, _kind, text, *_a, **_kw):
                if text == "Normal":
                    raise self.native_cmd_err()
                if text == "":
                    return types.SimpleNamespace(
                        prompt="Point to move from. Press Enter to use bounding box center:",
                        transition=1,
                        message=None,
                    )
                return self.first

            def close(self):
                closed_post.append(True)

        _FakePostSelectNativeSession.native_cmd_err = self.native_cmd.Unsupported
        self.native_cmd.Session = _FakePostSelectNativeSession

        cmd_post = self.commands.MoveCmd()
        cmd_post.begin(ctx_post)
        ctx_post.select_by_names(["L"])
        msg_enter, done_enter = cmd_post.feed("", ctx_post)
        self.assertFalse(done_enter, msg_enter)
        msg_norm, done_norm = cmd_post.feed("Normal", ctx_post)
        self.assertFalse(done_norm, msg_norm)
        self.assertIn("Move: Normal", msg_norm)
        self.assertEqual(closed_post, [True])
        cmd_post.feed("Wall", ctx_post)
        cmd_post.feed("0,0,0", ctx_post)
        msg_done, done_post = cmd_post.feed("4", ctx_post)
        self.assertTrue(done_post, msg_done)
        self.assertEqual(_ends(ctx_post.geom_by_name("L")), [(1, 0, 4.0), (2, 0, 4.0)])

    def test_rotate3d_surface_normal_copy_use_last_axis_and_refusals(self):
        self.commands._AngleCmd._last_axis_points.clear()
        ctx = _FakeCtx()
        ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        ctx.add("TopSrf", _StubSurface((0, 0, 0), (0, 0, 3)))

        # 90 deg about +Z normal at origin: (1,0,0)-(2,0,0) -> (0,1,0)-(0,2,0)
        cmd = self.commands.Rotate3DCmd()
        cmd.begin(ctx)
        cmd.feed("SurfaceNormal", ctx)
        cmd.feed("TopSrf", ctx)
        cmd.feed("0,0,0", ctx)
        msg, done = cmd.feed("90", ctx)
        self.assertTrue(done, msg)
        self.assertEqual(_ends(ctx.geom_by_name("L")), [(0, 1, 0), (0, 2, 0)])
        self.assertEqual(len(ctx.undo_changes), 1)

        # Reference-point live_xform preview works once first reference point is picked.
        ctx_ref = _FakeCtx()
        ctx_ref.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        ctx_ref.add("TopSrf", _StubSurface((0, 0, 0), (0, 0, 3)))
        cmd_ref = self.commands.Rotate3DCmd()
        cmd_ref.begin(ctx_ref)
        cmd_ref.feed("SurfaceNormal", ctx_ref)
        cmd_ref.feed("TopSrf", ctx_ref)
        cmd_ref.feed("0,0,0", ctx_ref)
        cmd_ref.feed("1,0,0", ctx_ref)
        live = cmd_ref.live_xform((0.0, 1.0, 0.0))
        self.assertIsNotNone(live)
        p = _StubPoint3d(1, 0, 0)
        p.Transform(live)
        self.assertEqual((round(p.X, 9) + 0.0, round(p.Y, 9) + 0.0, round(p.Z, 9) + 0.0), (0.0, 1.0, 0.0))

        # Subsequent Rotate3D UseLastAxis reuses the saved surface-normal axis!
        ctx2 = _FakeCtx()
        ctx2.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        _, msg2, done2 = self._run(ctx2, self.commands.Rotate3DCmd(), ["Copy=Yes", "UseLastAxis", "180"])
        self.assertTrue(done2, msg2)
        self.assertEqual(_ends(ctx2.geom_by_name("L")), [(1, 0, 0), (2, 0, 0)])
        copies = [o.Geometry for o in ctx2.model.file.Objects if o.Attributes.Name != "L"]
        self.assertEqual(len(copies), 1)
        self.assertEqual(_ends(copies[0]), [(-1, 0, 0), (-2, 0, 0)])

        # Non-surface refused by name with zero document changes
        ctx3 = _FakeCtx()
        ctx3.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        _, msg3, done3 = self._run(ctx3, self.commands.Rotate3DCmd(), ["SurfaceNormal", "L"])
        self.assertTrue(done3)
        self.assertIn("L is not a surface", msg3)
        self.assertEqual(_ends(ctx3.geom_by_name("L")), [(1, 0, 0), (2, 0, 0)])
        self.assertEqual(ctx3.undo_changes, [])

        # Repeated SurfaceNormal and UseLastAxis while SurfaceNormal is active are refused cleanly.
        ctx4 = _FakeCtx()
        ctx4.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
        cmd4 = self.commands.Rotate3DCmd()
        cmd4.begin(ctx4)
        cmd4.feed("SurfaceNormal", ctx4)
        msg_rep, done_rep = cmd4.feed("SurfaceNormal", ctx4)
        self.assertFalse(done_rep)
        self.assertIn("already active", msg_rep)
        msg_ula, done_ula = cmd4.feed("UseLastAxis", ctx4)
        self.assertFalse(done_ula)
        self.assertIn("cannot be combined", msg_ula)

    def test_refuses_triangulated_and_faceted_proxies_for_move_normal_and_rotate3d_surface_normal(self):
        face = _StubBrepFace(_StubSurface((0, 0, 0), (0, 0, 1)), False)
        proxies = [
            ("TriProxy", _StubBrep([face], user_strings={"narwhal_document_form": "triangulated"})),
            ("MeshBrep", _StubBrep([face], representation="mesh-derived")),
            ("FacetedBrep", _StubBrep([face], faceted=True)),
        ]
        for proxy_name, proxy_geom in proxies:
            for cls, opt in (
                (self.commands.MoveCmd, "Normal"),
                (self.commands.Rotate3DCmd, "SurfaceNormal"),
            ):
                with self.subTest(cmd=cls.name, proxy=proxy_name):
                    ctx = _FakeCtx()
                    ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
                    ctx.add(proxy_name, proxy_geom)
                    _, msg, done = self._run(ctx, cls(), [opt, proxy_name])
                    self.assertTrue(done)
                    self.assertIn(proxy_name, msg)
                    self.assertIn("triangulated or faceted proxy", msg)
                    self.assertEqual(_ends(ctx.geom_by_name("L")), [(1, 0, 0), (2, 0, 0)])
                    self.assertEqual(ctx.undo_changes, [])

    def test_subcrv_keeps_refusing_by_name_on_all_transform_commands(self):
        for cls in (
            self.commands.MoveCmd,
            self.commands.Rotate3DCmd,
            self.commands.ScaleCmd,
            self.commands.Scale2DCmd,
            self.commands.MirrorCmd,
        ):
            ctx = _FakeCtx()
            ctx.add("L", _StubCurve((0, 0, 0), (1, 0, 0)), select=True)
            cmd = cls()
            cmd.begin(ctx)
            msg, done = cmd.feed("SubCrv", ctx)
            self.assertFalse(done, f"{cls.name} SubCrv should stay open on refusal")
            self.assertIn("not implemented yet", msg or "", f"{cls.name} SubCrv: {msg!r}")

    def test_trimmed_face_refusal_and_acceptance_via_occt_master(self):
        # Isolated trim-check wiring: untrimmed foot (1.9, 1.9, 5) differs from
        # trimmed foot (sqrt(2), sqrt(2), 5) by 0.687 > tol -> refused by name.
        untrimmed_cap = _StubBrepFace(_StubSurface((1.9, 1.9, 5.0), (0, 0, 1)), False)
        cyl = _StubBrep([untrimmed_cap])
        r2 = math.sqrt(2.0)

        fake_kernel = types.SimpleNamespace(master_of=lambda g: "M" if g is cyl else None,
                                            recipe_of=lambda _g: None)
        fake_occt = types.SimpleNamespace(
            closest_point_and_normal_on_shape=lambda _m, _p: (0.687, (r2, r2, 5.0), (0.0, 0.0, 1.0))
        )
        bridge_mod = sys.modules["narwhal3d.bridge"]
        with patch.object(bridge_mod, "_occt", lambda: fake_occt, create=True), \
             patch.object(bridge_mod, "_kernel", lambda: fake_kernel, create=True):
            for cls, opt in ((self.commands.MoveCmd, "Normal"), (self.commands.Rotate3DCmd, "SurfaceNormal")):
                ctx = _FakeCtx()
                ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
                ctx.add("Cyl", cyl)
                _, msg, done = self._run(ctx, cls(), [opt, "Cyl", "1.9,1.9,5"])
                self.assertTrue(done)
                self.assertEqual(msg, f"{cls.name}: the picked point is not on Cyl")
                self.assertEqual(_ends(ctx.geom_by_name("L")), [(1, 0, 0), (2, 0, 0)])
                self.assertEqual(ctx.undo_changes, [])

    def test_refuses_failed_recipe_replay_and_missing_kernel_without_silent_fallback(self):
        # A geometry with a recipe whose replay fails (or whose kernel is unavailable)
        # must refuse by name rather than silently falling back to untrimmed NormalAt.
        untrimmed_cap = _StubBrepFace(_StubSurface((1.9, 1.9, 5.0), (0, 0, 1)), False)
        cyl = _StubBrep([untrimmed_cap])
        bridge_mod = sys.modules["narwhal3d.bridge"]

        fake_kernel_recipe = types.SimpleNamespace(
            master_of=lambda _g: None,
            recipe_of=lambda g: {"op": "cylinder"} if g is cyl else None,
        )

        # 1. Recipe replay raises -> refused by name (no silent untrimmed fallback).
        def _boom(_recipe):
            raise RuntimeError("corrupt recipe")

        occt_raises = types.SimpleNamespace(
            closest_point_and_normal_on_shape=lambda _m, _p: (0.0, (1.9, 1.9, 5.0), (0.0, 0.0, 1.0)),
            from_recipe=_boom,
        )
        # 2. Recipe replay returns None -> refused by name.
        occt_none = types.SimpleNamespace(
            closest_point_and_normal_on_shape=lambda _m, _p: (0.0, (1.9, 1.9, 5.0), (0.0, 0.0, 1.0)),
            from_recipe=lambda _recipe: None,
        )
        for occt_case in (occt_raises, occt_none):
            with patch.object(bridge_mod, "_occt", lambda c=occt_case: c, create=True), \
                 patch.object(bridge_mod, "_kernel", lambda: fake_kernel_recipe, create=True):
                for cls, opt in ((self.commands.MoveCmd, "Normal"), (self.commands.Rotate3DCmd, "SurfaceNormal")):
                    ctx = _FakeCtx()
                    ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
                    ctx.add("Cyl", cyl)
                    _, msg, done = self._run(ctx, cls(), [opt, "Cyl", "1.9,1.9,5", "3"])
                    self.assertTrue(done)
                    self.assertEqual(msg, f"{cls.name}: the exact surface could not be rebuilt; Normal is refused")
                    self.assertEqual(_ends(ctx.geom_by_name("L")), [(1, 0, 0), (2, 0, 0)])
                    self.assertEqual(ctx.undo_changes, [])

        # 3. Missing or failing OCCT / kernel when a recipe is present -> refused by name.
        def _raise_kernel():
            raise RuntimeError("kernel unavailable")

        for occt_fn, kernel_fn in (
            (lambda: None, lambda: fake_kernel_recipe),
            (_raise_kernel, lambda: fake_kernel_recipe),
            (lambda: occt_none, _raise_kernel),
        ):
            with patch.object(bridge_mod, "_occt", occt_fn, create=True), \
                 patch.object(bridge_mod, "_kernel", kernel_fn, create=True):
                for cls, opt in ((self.commands.MoveCmd, "Normal"), (self.commands.Rotate3DCmd, "SurfaceNormal")):
                    ctx = _FakeCtx()
                    ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
                    ctx.add("Cyl", cyl)
                    _, msg, done = self._run(ctx, cls(), [opt, "Cyl", "1.9,1.9,5", "3"])
                    self.assertTrue(done)
                    self.assertEqual(msg, f"{cls.name}: the exact surface kernel is unavailable; Normal is refused")
                    self.assertEqual(_ends(ctx.geom_by_name("L")), [(1, 0, 0), (2, 0, 0)])
                    self.assertEqual(ctx.undo_changes, [])

        # 4. Plain surface with NO master and NO recipe keeps the untrimmed NormalAt path
        # even when OCCT is unavailable.
        fake_kernel_empty = types.SimpleNamespace(
            master_of=lambda _g: None,
            recipe_of=lambda _g: None,
        )
        with patch.object(bridge_mod, "_occt", lambda: None, create=True), \
             patch.object(bridge_mod, "_kernel", lambda: fake_kernel_empty, create=True):
            ctx = _FakeCtx()
            ctx.add("L", _StubCurve((1, 0, 0), (2, 0, 0)), select=True)
            ctx.add("Plane", _StubSurface((0, 0, 0), (0, 0, 1)))
            _, msg, done = self._run(ctx, self.commands.MoveCmd(), ["Normal", "Plane", "0,0,0", "3"])
            self.assertTrue(done, msg)
            self.assertEqual(_ends(ctx.geom_by_name("L")), [(1.0, 0.0, 3.0), (2.0, 0.0, 3.0)])
            self.assertEqual(len(ctx.undo_changes), 1)


class TransformNormalTrimmedCylinderOcctTests(unittest.TestCase):
    """Real rhino3dm + OCCT acceptance tests for #403 (trimmed cylinder + oriented normals)."""

    @classmethod
    def setUpClass(cls):
        try:
            import rhino3dm as r3  # noqa: F401
            from OCP.BRepPrimAPI import BRepPrimAPI_MakeCylinder  # noqa: F401
        except Exception as exc:  # noqa: BLE001
            raise unittest.SkipTest(f"real rhino3dm + OCP required: {exc}") from exc

    def _cylinder_and_box_ctx(self):
        import rhino3dm as r3
        from OCP.BRepPrimAPI import BRepPrimAPI_MakeCylinder
        from narwhal3d import bridge, commands, kernel

        cyl = bridge.make_cylinder((0, 0, 0), 2.0, 5.0)
        if kernel.master_of(cyl) is None:
            kernel.register_master(cyl, BRepPrimAPI_MakeCylinder(2.0, 5.0).Shape())
        box = bridge.make_box((5, 1, 0), (6, 2, 0), 1.0)

        class _RealCtx(_FakeCtx):
            def geom_by_name(self, name):
                for o in self.model.file.Objects:
                    if (o.Attributes.Name or "").lower() == name.lower():
                        return o.Geometry
                return None

        ctx = _RealCtx()
        ctx.add("Box", box, select=True)
        ctx.add("Cyl", cyl)
        return r3, commands, ctx

    @staticmethod
    def _verts(brep):
        return [(v.Location.X, v.Location.Y, v.Location.Z) for v in brep.Vertices]

    def _run(self, ctx, cmd, inputs):
        cmd.begin(ctx)
        msg, done = None, False
        for line in inputs:
            msg, done = cmd.feed(line, ctx)
            if done:
                break
        return msg, done

    def test_trimmed_cylinder_move_normal_and_rotate3d_surface_normal(self):
        _, commands, ctx = self._cylinder_and_box_ctx()
        before = self._verts(ctx.geom_by_name("Box"))

        # 1. Pick (1.9, 1.9, 5) outside cap's circular trim -> refused, no doc change, no Undo.
        msg, done = self._run(ctx, commands.MoveCmd(), ["Normal", "Cyl", "1.9,1.9,5"])
        self.assertTrue(done)
        self.assertEqual(msg, "Move: the picked point is not on Cyl")
        self.assertEqual(self._verts(ctx.geom_by_name("Box")), before)
        self.assertEqual(ctx.undo_changes, [])

        # 2. Pick (1, 1, 5) inside top cap -> normal (0, 0, 1), distance 3 -> delta (0, 0, 3).
        _, commands, ctx = self._cylinder_and_box_ctx()
        before = self._verts(ctx.geom_by_name("Box"))
        msg, done = self._run(ctx, commands.MoveCmd(), ["Normal", "Cyl", "1,1,5", "3"])
        self.assertTrue(done, msg)
        after = self._verts(ctx.geom_by_name("Box"))
        for b, a in zip(before, after):
            self.assertLessEqual(math.dist(a, (b[0], b[1], b[2] + 3.0)), 1e-12)
        self.assertEqual(len(ctx.undo_changes), 1)

        # 3. Pick (2, 0, 2.5) on wall -> normal (1, 0, 0), distance 3 -> delta (3, 0, 0).
        _, commands, ctx = self._cylinder_and_box_ctx()
        before = self._verts(ctx.geom_by_name("Box"))
        msg, done = self._run(ctx, commands.MoveCmd(), ["Normal", "Cyl", "2,0,2.5", "3"])
        self.assertTrue(done, msg)
        after = self._verts(ctx.geom_by_name("Box"))
        for b, a in zip(before, after):
            self.assertLessEqual(math.dist(a, (b[0] + 3.0, b[1], b[2])), 1e-12)

        # 4. Pick (1, 1, 0) on bottom cap (reversed OCCT face) -> normal (0, 0, -1), dist 3 -> (0, 0, -3).
        _, commands, ctx = self._cylinder_and_box_ctx()
        before = self._verts(ctx.geom_by_name("Box"))
        msg, done = self._run(ctx, commands.MoveCmd(), ["Normal", "Cyl", "1,1,0", "3"])
        self.assertTrue(done, msg)
        after = self._verts(ctx.geom_by_name("Box"))
        for b, a in zip(before, after):
            self.assertLessEqual(math.dist(a, (b[0], b[1], b[2] - 3.0)), 1e-12)

        # 5. Pick (1, 1, 5.3) above cap, inside trim -> foot (1, 1, 5), normal (0, 0, 1), dist 3 -> (0, 0, 3).
        _, commands, ctx = self._cylinder_and_box_ctx()
        before = self._verts(ctx.geom_by_name("Box"))
        msg, done = self._run(ctx, commands.MoveCmd(), ["Normal", "Cyl", "1,1,5.3", "3"])
        self.assertTrue(done, msg)
        after = self._verts(ctx.geom_by_name("Box"))
        for b, a in zip(before, after):
            self.assertLessEqual(math.dist(a, (b[0], b[1], b[2] + 3.0)), 1e-12)

        # 6. Rotate3D SurfaceNormal: (1.9, 1.9, 5) refused; (2, 0, 2.5) rotates 90 deg about +X through (2,0,2.5).
        _, commands, ctx = self._cylinder_and_box_ctx()
        before = self._verts(ctx.geom_by_name("Box"))
        msg, done = self._run(ctx, commands.Rotate3DCmd(), ["SurfaceNormal", "Cyl", "1.9,1.9,5"])
        self.assertTrue(done)
        self.assertEqual(msg, "Rotate3D: the picked point is not on Cyl")
        self.assertEqual(self._verts(ctx.geom_by_name("Box")), before)
        self.assertEqual(ctx.undo_changes, [])

        _, commands, ctx = self._cylinder_and_box_ctx()
        before = self._verts(ctx.geom_by_name("Box"))
        msg, done = self._run(ctx, commands.Rotate3DCmd(), ["SurfaceNormal", "Cyl", "2,0,2.5", "90"])
        self.assertTrue(done, msg)
        after = self._verts(ctx.geom_by_name("Box"))
        # Closed-form 90 deg right-handed about (2, 0, 2.5) + t*(1, 0, 0):
        # (x, y, z) -> (x, 2.5 - z, 2.5 + y).
        for b, a in zip(before, after):
            expected = (b[0], 2.5 - b[2], 2.5 + b[1])
            self.assertLessEqual(math.dist(a, expected), 1e-12)


if __name__ == "__main__":
    unittest.main(verbosity=2)
