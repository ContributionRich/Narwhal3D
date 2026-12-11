"""Parity, C ABI boundary, refusal, and isolated command-wiring tests for
Rust-backed ``OffsetSrf ThroughPoint`` and ``Shell EditThickness`` (#54).

Standalone tests exercise ``narwhal3d.native_offset_shell`` and the C ABI
exports ``narwhal_pure_core_through_point_distance_v1``,
``narwhal_pure_core_validate_shell_thickness_v1``, and
``narwhal_pure_core_validate_shell_edit_v1`` directly against the compiled
``narwhal_pure_core`` shared library (DLL/SO).

Isolated command-wiring tests verify ``OffsetSrfCmd`` (``ThroughPoint``) and
``ShellCmd`` (``EditThickness`` and normal ``Shell``), including single-Undo
recording, ``DeleteInput``, sticky ``Distance`` preservation, recipe replay
with ``xform`` preservation, and clean refusal on invalid/non-shelled inputs.
They run identically whether ``rhino3dm`` is installed (Linux CI ``PURE_SUITES``)
or absent (Windows host).
"""
from __future__ import annotations

import ctypes
import importlib.util
import math
import os
from pathlib import Path
import random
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
_pkg = sys.modules["narwhal3d"]

from narwhal3d import native_offset_shell  # noqa: E402

try:
    import rhino3dm as _r3  # noqa: F401
    _HAVE_RHINO3DM = True
except ImportError:
    _HAVE_RHINO3DM = False


def _oracle_through_point_distance(point, foot, normal, tolerance=0.0):
    """Independent test-only specification oracle for signed through-point distance."""
    nx, ny, nz = (float(c) for c in normal)
    n_len = math.sqrt(nx * nx + ny * ny + nz * nz)
    if not math.isfinite(n_len) or n_len <= 1e-12:
        raise ValueError("degenerate")
    ux, uy, uz = nx / n_len, ny / n_len, nz / n_len
    dx = float(point[0]) - float(foot[0])
    dy = float(point[1]) - float(foot[1])
    dz = float(point[2]) - float(foot[2])
    dist = dx * ux + dy * uy + dz * uz
    if abs(dist) <= float(tolerance):
        raise ValueError("zero")
    return dist


def _oracle_validate_shell_edit(recipe, new_thickness):
    """Independent test-only specification oracle for Shell EditThickness validation."""
    if not isinstance(recipe, dict) or recipe.get("kind") != "shell":
        raise ValueError("not shell")
    base = recipe.get("a")
    if not isinstance(base, dict) or not base.get("kind"):
        raise ValueError("invalid recipe")
    raw_remove = recipe.get("remove")
    if not isinstance(raw_remove, (list, tuple)) or not raw_remove:
        raise ValueError("invalid recipe")
    old_t = recipe.get("thickness")
    if type(old_t) is bool or old_t is None or not math.isfinite(float(old_t)) or float(old_t) <= 0.0:
        raise ValueError("invalid recipe")
    if type(new_thickness) is bool or not math.isfinite(float(new_thickness)) or float(new_thickness) <= 0.0:
        raise ValueError("invalid thickness")
    faces = set()
    for f in raw_remove:
        if type(f) is bool or not isinstance(f, int) or f <= 0 or f > 0xFFFF_FFFF:
            raise ValueError("invalid recipe")
        faces.add(f)
    return tuple(sorted(faces)), float(new_thickness)


class OffsetShellNativeTests(unittest.TestCase):
    def setUp(self):
        native_offset_shell._reset_for_tests()

    def test_through_point_distance_parity_with_oracle(self):
        # Independent closed-form hand-derived asymmetric/tilted/off-edge cases:
        # Normal (2, -3, 6) has exact norm sqrt(4+9+36) = 7; tangent (3, 2, 0) is
        # strictly orthogonal (2*3 - 3*2 + 6*0 = 0), so adding any multiple of
        # tangent moves the point off-edge while preserving exact signed projection.
        closed_form_cases = [
            (
                (1.5 + 3.5 * (2.0 / 7.0) + 12.0, -2.0 + 3.5 * (-3.0 / 7.0) + 8.0, 0.75 + 3.5 * (6.0 / 7.0)),
                (1.5, -2.0, 0.75),
                (2.0, -3.0, 6.0),
                1e-6,
                3.5,
            ),
            (
                (1.5 - 2.25 * (2.0 / 7.0) - 9.0, -2.0 - 2.25 * (-3.0 / 7.0) - 6.0, 0.75 - 2.25 * (6.0 / 7.0)),
                (1.5, -2.0, 0.75),
                (14.0, -21.0, 42.0),  # 7x scaled unnormalized normal
                1e-6,
                -2.25,
            ),
        ]
        for pt, ft, nm, tol, exact in closed_form_cases:
            with self.subTest(closed_form=exact):
                before = native_offset_shell._native_calls
                got = native_offset_shell.through_point_distance(pt, ft, nm, tol)
                self.assertEqual(native_offset_shell._native_calls, before + 1)
                self.assertAlmostEqual(got, exact, places=12)

        cases = [
            ((1.0, 1.0, 3.0), (1.0, 1.0, 0.0), (0.0, 0.0, 1.0), 1e-6),
            ((9.0, 9.0, -1.5), (4.0, 4.0, 0.0), (0.0, 0.0, 1.0), 1e-6),
            ((3.0, 3.0, 7.0), (1.0, 1.0, 0.0), (10.0, 10.0, 0.0), 1e-6),
            ((-2.5, 4.0, 1.25), (0.5, -1.0, 0.25), (0.0, -3.0, 4.0), 1e-9),
        ]
        rng = random.Random(20261208)
        for _ in range(30):
            foot = tuple(rng.uniform(-10.0, 10.0) for _ in range(3))
            normal = (rng.uniform(-5.0, 5.0), rng.uniform(-5.0, 5.0), rng.uniform(0.5, 5.0))
            signed = rng.choice((-1.0, 1.0)) * rng.uniform(0.05, 8.0)
            n_len = math.sqrt(sum(c * c for c in normal))
            # Add an off-edge tangential offset to ensure projection along normal is exact.
            tang = (normal[1], -normal[0], 0.0)
            point = tuple(
                foot[i] + signed * (normal[i] / n_len) + 0.7 * tang[i]
                for i in range(3)
            )
            cases.append((point, foot, normal, 1e-6))

        for pt, ft, nm, tol in cases:
            with self.subTest(point=pt, foot=ft):
                before = native_offset_shell._native_calls
                got = native_offset_shell.through_point_distance(pt, ft, nm, tol)
                self.assertEqual(native_offset_shell._native_calls, before + 1)
                want = _oracle_through_point_distance(pt, ft, nm, tol)
                self.assertAlmostEqual(got, want, places=11)

    def test_through_point_refusals(self):
        with self.assertRaisesRegex(ValueError, "lies on the surface"):
            native_offset_shell.through_point_distance(
                (2.0, 2.0, 0.0), (2.0, 2.0, 0.0), (0.0, 0.0, 1.0), 1e-6
            )
        with self.assertRaisesRegex(ValueError, "lies on the surface"):
            native_offset_shell.through_point_distance(
                (2.0, 2.0, 5e-7), (2.0, 2.0, 0.0), (0.0, 0.0, 1.0), 1e-6
            )
        with self.assertRaisesRegex(ValueError, "degenerate"):
            native_offset_shell.through_point_distance(
                (2.0, 2.0, 3.0), (2.0, 2.0, 0.0), (0.0, 0.0, 0.0), 1e-6
            )
        with self.assertRaises(ValueError):
            native_offset_shell.through_point_distance(
                (float("nan"), 0.0, 1.0), (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), 1e-6
            )
        with self.assertRaises(ValueError):
            native_offset_shell.through_point_distance(
                (0.0, 0.0, 1.0), (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), -1e-6
            )

    def test_validate_shell_thickness(self):
        before = native_offset_shell._native_calls
        self.assertEqual(native_offset_shell.validate_shell_thickness(1.25), 1.25)
        self.assertEqual(native_offset_shell._native_calls, before + 1)
        for bad in (0.0, -0.5, float("nan"), float("inf"), True, False, "abc"):
            with self.assertRaisesRegex(ValueError, "positive"):
                native_offset_shell.validate_shell_thickness(bad)
        with self.assertRaisesRegex(ValueError, "positive"):
            native_offset_shell.validate_shell_thickness(1e-7, tolerance=1e-6)

    def test_validate_shell_edit_parity_and_refusals(self):
        good_recipe = {
            "kind": "shell",
            "a": {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0},
            "remove": [6, 2, 6, 1],
            "thickness": 1.0,
        }
        before = native_offset_shell._native_calls
        faces, t = native_offset_shell.validate_shell_edit(good_recipe, 0.75)
        self.assertEqual(native_offset_shell._native_calls, before + 1)
        self.assertEqual((faces, t), _oracle_validate_shell_edit(good_recipe, 0.75))
        self.assertEqual(faces, (1, 2, 6))
        self.assertEqual(t, 0.75)

        # Non-shelled / recipe-less objects refused cleanly by name
        for non_shell in (None, {}, {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0}, "bad"):
            with self.assertRaisesRegex(ValueError, "not created by Shell"):
                native_offset_shell.validate_shell_edit(non_shell, 1.0)

        # Malformed shell recipes refused cleanly
        bad_recipes = [
            {"kind": "shell", "remove": [1], "thickness": 1.0},
            {"kind": "shell", "a": {}, "remove": [1], "thickness": 1.0},
            {"kind": "shell", "a": {"kind": "box"}, "remove": [], "thickness": 1.0},
            {"kind": "shell", "a": {"kind": "box"}, "remove": [0], "thickness": 1.0},
            {"kind": "shell", "a": {"kind": "box"}, "remove": [-3], "thickness": 1.0},
            {"kind": "shell", "a": {"kind": "box"}, "remove": [True], "thickness": 1.0},
            {"kind": "shell", "a": {"kind": "box"}, "remove": [1], "thickness": 0.0},
            {"kind": "shell", "a": {"kind": "box"}, "remove": [1], "thickness": None},
        ]
        for bad_rec in bad_recipes:
            with self.assertRaisesRegex(ValueError, "incomplete or invalid"):
                native_offset_shell.validate_shell_edit(bad_rec, 1.0)

        # Non-positive / non-finite new thickness refused cleanly
        for bad_t in (0.0, -2.0, float("nan"), float("inf"), True):
            with self.assertRaisesRegex(ValueError, "positive"):
                native_offset_shell.validate_shell_edit(good_recipe, bad_t)

    def test_direct_c_abi_short_buffer_overlap_and_sentinels(self):
        fn_tp, fn_th, fn_se, _fn_op = native_offset_shell._binding()

        # ThroughPoint: null output / overlap / zero distance preserve sentinel
        pt = (ctypes.c_double * 3)(1.0, 2.0, 4.0)
        ft = (ctypes.c_double * 3)(1.0, 2.0, 1.0)
        nm = (ctypes.c_double * 3)(0.0, 0.0, 2.0)
        out_d = ctypes.c_double(-999.0)
        self.assertEqual(fn_tp(pt, ft, nm, 1e-6, None), -1)
        self.assertEqual(fn_tp(pt, ft, nm, 1e-6, pt), -1)
        self.assertEqual(list(pt), [1.0, 2.0, 4.0])
        self.assertEqual(fn_tp(ft, ft, nm, 1e-6, ctypes.byref(out_d)), 2)
        self.assertEqual(out_d.value, -999.0)
        self.assertEqual(fn_tp(pt, ft, nm, 1e-6, ctypes.byref(out_d)), 0)
        self.assertAlmostEqual(out_d.value, 3.0, places=12)

        # Validate shell thickness: null output / non-positive preserve sentinel
        out_t = ctypes.c_double(-888.0)
        self.assertEqual(fn_th(1.0, 0.0, None), -1)
        self.assertEqual(fn_th(-1.0, 0.0, ctypes.byref(out_t)), 4)
        self.assertEqual(out_t.value, -888.0)
        self.assertEqual(fn_th(2.5, 0.0, ctypes.byref(out_t)), 0)
        self.assertEqual(out_t.value, 2.5)

        # Validate shell edit: two-pass short buffer, null pointers, sentinels
        remove = (ctypes.c_int64 * 4)(5, 2, 5, 1)
        sentinel = native_offset_shell._SENTINEL_U32
        out_buf = (ctypes.c_uint32 * 4)(sentinel, sentinel, sentinel, sentinel)
        out_len = ctypes.c_size_t(0xDEAD)
        out_t2 = ctypes.c_double(-777.0)

        # Short buffer (capacity=2 < 3 unique faces) -> rc=1, writes out_len=3, leaves buf & t untouched
        rc_short = fn_se(
            1, 1, remove, 4, 1.0, 2.25, out_buf, 2, ctypes.byref(out_len), ctypes.byref(out_t2)
        )
        self.assertEqual(rc_short, 1)
        self.assertEqual(out_len.value, 3)
        self.assertEqual(list(out_buf), [sentinel] * 4)
        self.assertEqual(out_t2.value, -777.0)

        # Null out_len -> rc=-1, leaves buf & t untouched
        self.assertEqual(fn_se(1, 1, remove, 4, 1.0, 2.25, out_buf, 4, None, ctypes.byref(out_t2)), -1)
        self.assertEqual(list(out_buf), [sentinel] * 4)
        self.assertEqual(out_t2.value, -777.0)

        # Sufficient buffer -> rc=0, sorted deduplicated faces, trailing slot untouched
        rc_ok = fn_se(
            1, 1, remove, 4, 1.0, 2.25, out_buf, 4, ctypes.byref(out_len), ctypes.byref(out_t2)
        )
        self.assertEqual(rc_ok, 0)
        self.assertEqual(out_len.value, 3)
        self.assertEqual(list(out_buf), [1, 2, 5, sentinel])
        self.assertEqual(out_t2.value, 2.25)

    def test_missing_or_empty_native_library_fails_closed(self):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_offset_shell._reset_for_tests()
            with self.assertRaises(native_offset_shell.NativeOffsetShellError):
                native_offset_shell.through_point_distance(
                    (0, 0, 1), (0, 0, 0), (0, 0, 1), 1e-6
                )
            with self.assertRaises(native_offset_shell.NativeOffsetShellError):
                native_offset_shell.validate_shell_thickness(1.0)
            with self.assertRaises(native_offset_shell.NativeOffsetShellError):
                native_offset_shell.validate_shell_edit(
                    {"kind": "shell", "a": {"kind": "box"}, "remove": [1], "thickness": 1.0}, 2.0
                )
        native_offset_shell._reset_for_tests()


class _FakeBrep:
    """Minimal Brep stand-in carrying user strings and a single-face NURBS surface."""

    def __init__(self, recipe=None, surface=None, single_surface=False):
        self._strings = {}
        if recipe is not None:
            import json
            self._strings["narwhal.recipe"] = json.dumps(recipe, sort_keys=True)
        self.Faces = [_FakeFace(surface)] if surface is not None else []
        self._single_surface = single_surface

    def GetUserString(self, key):
        return self._strings.get(key, "")

    def SetUserString(self, key, value):
        self._strings[key] = str(value)
        return True

    @classmethod
    def CreateFromSurface(cls, srf):
        return cls(surface=srf, single_surface=True)


class _FakeFace:
    def __init__(self, srf):
        self._srf = srf

    def ToNurbsSurface(self):
        return self._srf


class _FakeVec:
    def __init__(self, x, y, z):
        self.X, self.Y, self.Z = float(x), float(y), float(z)


class _FakePlanarSurface:
    def __init__(self, z=0.0, normal=(0.0, 0.0, 1.0)):
        self.z = float(z)
        self._normal = normal

    def NormalAt(self, u, v):
        return _FakeVec(*self._normal)


class _FakeUndoStack:
    def __init__(self):
        self.records = []
        self._open = None
        self._mutated = False

    def begin(self, name):
        self._open = name
        self._mutated = False

    def mark_mutated(self):
        if self._open is not None:
            self._mutated = True

    def end(self):
        if self._open is not None:
            if self._mutated:
                self.records.append(self._open)
            self._open = None
            self._mutated = False

    def abandon(self):
        self._open = None
        self._mutated = False


class _FakeModel:
    def __init__(self, undo=None):
        self._by_name = {}
        self._id_by_name = {}
        self._next_id = 1
        self.removed_ids = []
        self.tolerance = 1e-6
        self._undo = undo

    def add(self, name, geom):
        oid = self._next_id
        self._next_id += 1
        self._by_name[name] = geom
        self._id_by_name[name] = oid
        if self._undo is not None:
            self._undo.mark_mutated()
        return oid

    def object_id_by_name(self, name):
        return self._id_by_name.get(name)

    def remove_object(self, oid):
        self.removed_ids.append(oid)
        if self._undo is not None:
            self._undo.mark_mutated()
        for k, v in list(self._id_by_name.items()):
            if v == oid:
                del self._id_by_name[k]
                self._by_name.pop(k, None)
                break


class _FakeCtx:
    def __init__(self, bpy_objects=None):
        self.undo = _FakeUndoStack()
        self.model = _FakeModel(undo=self.undo)
        self.selected = []
        self.added = []
        self._bpy_objects = bpy_objects if bpy_objects is not None else {}

    def begin_undo(self, name):
        self.undo.begin(name)

    def end_undo(self):
        self.undo.end()

    def add(self, name, geom):
        self.model.add(name, geom)
        self._bpy_objects[name] = types.SimpleNamespace(name=name)

    def geom_by_name(self, name):
        return self.model._by_name.get(name)

    def object_by_name(self, name):
        return self._bpy_objects.get(name)

    def add_geometry(self, geom, base_name):
        display = base_name
        idx = 1
        while display in self.model._by_name:
            display = f"{base_name}.{idx:03d}"
            idx += 1
        oid = self.model.add(display, geom)
        self._bpy_objects[display] = types.SimpleNamespace(name=display)
        self.added.append((display, geom))
        return oid, display

    def selected_names(self):
        return list(self.selected)


class _IsolatedCommandsTestBase(unittest.TestCase):
    """Load `narwhal3d.commands` and `narwhal3d.bridge` cleanly with isolated stubs
    bound onto BOTH `sys.modules` and `narwhal3d` package attributes, restoring both
    in `addCleanup` so the tests run identically with or without `rhino3dm`."""

    def _install_stub(self, mod_name, module_obj):
        had_sys = mod_name in sys.modules
        prev_sys = sys.modules.get(mod_name)
        sys.modules[mod_name] = module_obj
        pkg_attr = None
        had_attr = False
        prev_attr = None
        if mod_name.startswith("narwhal3d.") and "." not in mod_name[len("narwhal3d."):]:
            pkg_attr = mod_name[len("narwhal3d."):]
            had_attr = hasattr(_pkg, pkg_attr)
            prev_attr = getattr(_pkg, pkg_attr, None)
            setattr(_pkg, pkg_attr, module_obj)

        def _restore():
            if had_sys:
                sys.modules[mod_name] = prev_sys
            else:
                sys.modules.pop(mod_name, None)
            if pkg_attr is not None:
                if had_attr:
                    setattr(_pkg, pkg_attr, prev_attr)
                elif hasattr(_pkg, pkg_attr):
                    delattr(_pkg, pkg_attr)

        self.addCleanup(_restore)
        return module_obj

    def _load_real_submodule(self, name):
        full = f"narwhal3d.{name}"
        had_sys = full in sys.modules
        prev_sys = sys.modules.get(full)
        had_attr = hasattr(_pkg, name)
        prev_attr = getattr(_pkg, name, None)
        spec = importlib.util.spec_from_file_location(full, ROOT / "narwhal3d" / f"{name}.py")
        mod = importlib.util.module_from_spec(spec)
        sys.modules[full] = mod
        setattr(_pkg, name, mod)

        def _restore():
            if had_sys:
                sys.modules[full] = prev_sys
            else:
                sys.modules.pop(full, None)
            if had_attr:
                setattr(_pkg, name, prev_attr)
            elif hasattr(_pkg, name):
                delattr(_pkg, name)

        self.addCleanup(_restore)
        spec.loader.exec_module(mod)
        return mod

    def _load_isolated_commands(self):
        # Provide minimal r3, bpy, bridge, nearest, offset, and kernel stubs so
        # ShellCmd and OffsetSrfCmd execute real command logic without OCP/Blender.
        fake_r3 = types.ModuleType("rhino3dm")
        fake_r3.Brep = _FakeBrep
        fake_r3.Point3d = lambda x=0, y=0, z=0: _FakeVec(x, y, z)
        fake_r3.Vector3d = lambda x=0, y=0, z=0: _FakeVec(x, y, z)
        fake_r3.Plane = types.SimpleNamespace(WorldXY=lambda: None)
        fake_r3.Transform = types.SimpleNamespace(Identity=lambda: None)
        fake_r3.File3dm = object
        fake_r3.Curve = object
        fake_r3.NurbsCurve = object
        fake_r3.NurbsSurface = object
        fake_r3.Mesh = object
        fake_r3.Point = object
        fake_r3.Polyline = object
        fake_r3.PolylineCurve = object
        fake_r3.LineCurve = object
        fake_r3.ArcCurve = object
        fake_r3.Circle = object
        fake_r3.Arc = object
        fake_r3.Line = object
        fake_r3.Sphere = object
        fake_r3.Cylinder = object
        fake_r3.Cone = object
        fake_r3.Box = object
        fake_r3.BoundingBox = object
        fake_r3.Interval = object
        fake_r3.Extrusion = object
        fake_r3.SubD = object
        fake_r3.Surface = object
        fake_r3.BrepFace = object
        fake_r3.AnnotationBase = object
        fake_r3.TextDot = object
        fake_r3.ObjectAttributes = object
        fake_r3.Layer = object
        fake_r3.Group = object
        fake_r3.Point4d = object
        fake_r3.Point2d = object
        self._install_stub("rhino3dm", fake_r3)

        removed_scene_objects = []
        fake_bpy_objects = {}
        fake_bpy = types.ModuleType("bpy")
        fake_bpy.data = types.SimpleNamespace(
            objects=types.SimpleNamespace(
                get=lambda display_name: fake_bpy_objects.get(display_name),
                remove=lambda ob, do_unlink=True: (
                    removed_scene_objects.append(ob.name),
                    fake_bpy_objects.pop(ob.name, None),
                ),
            )
        )
        self._install_stub("bpy", fake_bpy)

        # Execute the REAL production `edit_shell_thickness_occt` function from
        # `narwhal3d/bridge.py` (never a copy of its logic), injecting only host
        # kernel/OCCT handles so any bug in `bridge.edit_shell_thickness_occt` fails.
        import ast

        replayed_recipes = []
        occt_fail = {"msg": None, "airtight": True, "missing": False}

        fake_occt = types.SimpleNamespace(
            from_recipe=lambda rec: (
                (_ for _ in ()).throw(RuntimeError(occt_fail["msg"]))
                if occt_fail["msg"]
                else (replayed_recipes.append(dict(rec)) or {"shape": dict(rec)})
            ),
            is_airtight=lambda shape: occt_fail["airtight"],
        )

        import json as _json

        fake_kernel = types.ModuleType("narwhal3d.kernel")
        fake_kernel.recipe_of = lambda geom: (
            _json.loads(geom.GetUserString("narwhal.recipe"))
            if geom is not None and geom.GetUserString("narwhal.recipe")
            else None
        )
        self._install_stub("narwhal3d.kernel", fake_kernel)

        offset_calls = []
        shell_calls = []

        bridge_src = (ROOT / "narwhal3d" / "bridge.py").read_text(encoding="utf-8")
        bridge_tree = ast.parse(bridge_src, filename=str(ROOT / "narwhal3d" / "bridge.py"))
        edit_nodes = [
            node for node in bridge_tree.body
            if isinstance(node, ast.FunctionDef)
            and node.name in ("edit_shell_thickness_occt", "offset_polysurface_occt")
        ]
        self.assertEqual(len(edit_nodes), 2)
        bridge_ns = {
            "__name__": "narwhal3d.bridge",
            "__package__": "narwhal3d",
            "r3": fake_r3,
            "_occt": lambda: None if occt_fail["missing"] else fake_occt,
            "_kernel": lambda: fake_kernel,
            "_occt_operand": lambda geom: (
                {"shape": fake_kernel.recipe_of(geom)}
                if geom is not None and fake_kernel.recipe_of(geom)
                else None
            ),
            "record_exact_recipe": lambda geom: False,
            "occt_backed": lambda out_shape, rec: _FakeBrep(recipe=rec),
        }
        bridge_ast = ast.Module(body=edit_nodes, type_ignores=[])
        ast.fix_missing_locations(bridge_ast)
        exec(compile(bridge_ast, str(ROOT / "narwhal3d" / "bridge.py"), "exec"), bridge_ns)
        _edit_shell_thickness_occt = bridge_ns["edit_shell_thickness_occt"]
        _offset_polysurface_occt = bridge_ns["offset_polysurface_occt"]

        def _shell_occt(geom, remove_points, thickness, remove_faces=()):
            shell_calls.append((geom, list(remove_points), float(thickness), list(remove_faces)))
            base = fake_kernel.recipe_of(geom) or {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0}
            rem = list(remove_faces) or [1]
            return _FakeBrep(recipe={"kind": "shell", "a": base, "remove": rem, "thickness": float(thickness)})

        def _offset_surface_solid(geom, distance):
            offset_calls.append(("solid", geom, float(distance)))
            return _FakeBrep(recipe={"kind": "thick_surface", "distance": float(distance)})

        fake_bridge = types.ModuleType("narwhal3d.bridge")
        fake_bridge.is_single_surface = lambda geom: bool(getattr(geom, "_single_surface", False))
        fake_bridge.offset_surface_solid = _offset_surface_solid
        fake_bridge.offset_polysurface_occt = _offset_polysurface_occt
        fake_bridge.shell_occt = _shell_occt
        fake_bridge.edit_shell_thickness_occt = _edit_shell_thickness_occt
        self._install_stub("narwhal3d.bridge", fake_bridge)

        fake_nearest = types.ModuleType("narwhal3d.nearest")
        fake_nearest.closest_point_on_surface = lambda ns, pt: types.SimpleNamespace(
            u=0.5, v=0.5, point=(min(max(pt[0], 0.0), 4.0), min(max(pt[1], 0.0), 4.0), ns.z)
        )
        self._install_stub("narwhal3d.nearest", fake_nearest)

        fake_offset = types.ModuleType("narwhal3d.offset")

        def _surface_offset(ns, distance):
            offset_calls.append(("surface", ns, float(distance)))
            return types.SimpleNamespace(curve=_FakePlanarSurface(z=ns.z + float(distance)), warning="")

        fake_offset.surface_offset = _surface_offset
        self._install_stub("narwhal3d.offset", fake_offset)

        # Load real options + numparse/coords if available; otherwise minimal compatible parser.
        # Note: commands.py imports several lightweight submodules; we isolate ShellCmd and
        # OffsetSrfCmd directly by loading real commands.py with only host-dependent modules stubbed.
        fake_model_mod = types.ModuleType("narwhal3d.model")
        fake_model_mod.NarwhalModel = _FakeModel
        self._install_stub("narwhal3d.model", fake_model_mod)

        fake_cplane = types.ModuleType("narwhal3d.cplane")
        fake_cplane.WORLD_TOP = types.SimpleNamespace(
            origin=(0.0, 0.0, 0.0), x=(1.0, 0.0, 0.0), y=(0.0, 1.0, 0.0), z=(0.0, 0.0, 1.0)
        )
        fake_cplane.CPlane = type("CPlane", (), {})
        fake_cplane.to_world = lambda cp, pt: tuple(float(c) for c in pt)
        fake_cplane.to_cplane = lambda cp, pt: tuple(float(c) for c in pt)
        fake_cplane.normalize = lambda v: (
            None if math.sqrt(v[0] ** 2 + v[1] ** 2 + v[2] ** 2) <= 1e-12
            else tuple(c / math.sqrt(v[0] ** 2 + v[1] ** 2 + v[2] ** 2) for c in v)
        )
        fake_cplane.dot = lambda a, b: a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
        self._install_stub("narwhal3d.cplane", fake_cplane)

        # Ensure real narwhal3d.options is loaded (or stubbed minimally if native deps missing).
        # Let's load real options + commands via AST/exec or direct import:
        # commands.py imports: options, coords, numparse, bridge, cplane, model, ...
        # Let's check if native_coords/numparse work with NARWHAL_PURE_CORE; they do!
        for sub in ("native_library", "native_platform", "native_pure", "native_coords",
                    "numparse", "coords", "options"):
            if (ROOT / "narwhal3d" / f"{sub}.py").exists():
                try:
                    self._load_real_submodule(sub)
                except Exception:
                    pass

        # Stub remaining heavy/UI submodules that commands.py imports at top level.
        for stub_name in (
            "display_commands", "import_commands", "solid_commands", "surface_commands",
            "native_command", "native_command_search", "native_history", "native_selection",
            "native_document_session", "native_ui_content", "native_macro_plan",
            "toolbar_macro_data", "history", "selection", "preview", "viewport",
            "snaps", "grid", "units", "layers", "groups", "linetypes", "printwidths",
            "dimensions", "annotation", "text_entities", "hatch", "block", "picture",
            "mesh_ops", "subd_ops", "file_io", "export", "audit", "ai_agent",
        ):
            mod = types.ModuleType(f"narwhal3d.{stub_name}")
            self._install_stub(f"narwhal3d.{stub_name}", mod)

        # Extract ShellCmd, OffsetSrfCmd, and minimal Command harness by importing commands
        # if possible, or fall back to extracting the real classes directly from commands.py
        # (ensuring we always execute the REAL ShellCmd and OffsetSrfCmd source code).
        cmd_src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        ns = {
            "__name__": "narwhal3d.commands",
            "__package__": "narwhal3d",
            "r3": fake_r3,
            "bridge": fake_bridge,
            "cplane": fake_cplane,
            "opts": sys.modules["narwhal3d.options"],
            "OBJECTS": "objects",
            "OBJECTS_MULTI": "objects_multi",
            "SELECTION_KINDS": ("objects", "objects_multi"),
            "POINT": "point",
            "TEXT": "text",
            "NUMBER": "number",
            "DISTANCE": "distance",
            "NarwhalContext": object,
            "parse_number": lambda s: float(s),
            "parse_point": lambda s, cp=None, base=None: tuple(float(p) for p in s.split(",")),
            "_num": lambda v: f"{float(v):g}",
            "_document_tolerance": lambda ctx: getattr(getattr(ctx, "model", None), "tolerance", 1e-6),
            "_remove_object_from_scene": lambda ob: (
                removed_scene_objects.append(ob.name),
                fake_bpy_objects.pop(ob.name, None),
            ),
            "_sub3": lambda a, b: (a[0] - b[0], a[1] - b[1], a[2] - b[2]),
        }

        # Execute the real Command base class + ShellCmd + OffsetSrfCmd from commands.py AST
        import ast

        tree = ast.parse(cmd_src, filename=str(ROOT / "narwhal3d" / "commands.py"))
        wanted = {"Command", "ShellCmd", "OffsetSrfCmd"}
        selected_nodes = [
            node for node in tree.body
            if isinstance(node, ast.ClassDef) and node.name in wanted
        ]
        self.assertEqual({n.name for n in selected_nodes}, wanted)
        mod_ast = ast.Module(body=selected_nodes, type_ignores=[])
        ast.fix_missing_locations(mod_ast)
        exec(compile(mod_ast, str(ROOT / "narwhal3d" / "commands.py"), "exec"), ns)

        return types.SimpleNamespace(
            ShellCmd=ns["ShellCmd"],
            OffsetSrfCmd=ns["OffsetSrfCmd"],
            replayed_recipes=replayed_recipes,
            occt_fail=occt_fail,
            offset_calls=offset_calls,
            shell_calls=shell_calls,
            removed_scene_objects=removed_scene_objects,
            fake_bpy_objects=fake_bpy_objects,
            bridge=fake_bridge,
            kernel=fake_kernel,
        )


class CommandWiringTests(_IsolatedCommandsTestBase):
    def setUp(self):
        native_offset_shell._reset_for_tests()
        self.env = self._load_isolated_commands()
        self.env.OffsetSrfCmd._sticky_distance[0] = 1.0

    def _drive(self, cmd_cls, inputs, ctx, select=()):
        cmd = cmd_cls()
        ctx.selected = list(select)
        if select and getattr(cmd, "preselect_names", 0):
            cmd.args.append(select[0])
            cmd.step_index = 1
        msg, done = None, False
        for line in inputs:
            msg, done = cmd.feed(line, ctx)
            if done:
                break
        return cmd, msg, done

    def test_shell_edit_thickness_preselected_replays_recipe_in_single_undo(self):
        ctx = _FakeCtx(self.env.fake_bpy_objects)
        orig_recipe = {
            "kind": "shell",
            "a": {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0},
            "remove": [6, 2, 6],
            "thickness": 1.0,
            "xform": [1, 0, 0, 5, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
        }
        ctx.add("Shell", _FakeBrep(recipe=orig_recipe))

        cmd, msg, done = self._drive(self.env.ShellCmd, ["EditThickness", "2.5"], ctx, select=["Shell"])
        self.assertTrue(done, msg)
        self.assertIn("Updated", msg)
        self.assertIn("2.5", msg)
        # Single Undo step recorded for the execution
        self.assertEqual(ctx.undo.records, ["Shell"])
        # Durable recipe replayed with sorted deduplicated faces, updated thickness, preserved xform
        self.assertEqual(len(self.env.replayed_recipes), 1)
        replayed = self.env.replayed_recipes[0]
        self.assertEqual(replayed["kind"], "shell")
        self.assertEqual(replayed["remove"], [2, 6])
        self.assertEqual(replayed["thickness"], 2.5)
        self.assertEqual(replayed["xform"], orig_recipe["xform"])
        # DeleteInput=True removed old object via model.remove_object(oid) and scene
        self.assertEqual(len(ctx.model.removed_ids), 1)
        self.assertEqual(self.env.removed_scene_objects, ["Shell"])
        self.assertEqual(len(ctx.added), 1)

    def test_shell_edit_thickness_before_selection_and_delete_input_no(self):
        ctx = _FakeCtx(self.env.fake_bpy_objects)
        orig_recipe = {
            "kind": "shell",
            "a": {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0},
            "remove": [1],
            "thickness": 1.0,
        }
        ctx.add("MyShell", _FakeBrep(recipe=orig_recipe))

        cmd, msg, done = self._drive(
            self.env.ShellCmd, ["DeleteInput=No", "EditThickness", "MyShell", "0.5"], ctx
        )
        self.assertTrue(done, msg)
        self.assertEqual(self.env.replayed_recipes[-1]["thickness"], 0.5)
        # DeleteInput=No preserves original object
        self.assertEqual(ctx.model.removed_ids, [])
        self.assertIsNotNone(ctx.geom_by_name("MyShell"))
        self.assertEqual(len(ctx.added), 1)

    def test_shell_edit_thickness_enter_uses_thickness_option_and_ignores_pick_face(self):
        ctx = _FakeCtx(self.env.fake_bpy_objects)
        orig_recipe = {
            "kind": "shell",
            "a": {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0},
            "remove": [3],
            "thickness": 1.0,
        }
        ctx.add("Shell", _FakeBrep(recipe=orig_recipe))

        cmd, msg, done = self._drive(
            self.env.ShellCmd, ["Thickness=1.75", "EditThickness"], ctx, select=["Shell"]
        )
        self.assertFalse(done)
        self.assertIsNone(cmd.pick_face("Shell", 2, (0, 0, 0), ctx))
        self.assertEqual(cmd._faces, [])
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done, msg)
        self.assertEqual(self.env.replayed_recipes[-1]["thickness"], 1.75)
        self.assertEqual(self.env.replayed_recipes[-1]["remove"], [3])

    def test_shell_edit_thickness_refuses_non_shelled_and_invalid_thickness_without_mutation(self):
        ctx = _FakeCtx(self.env.fake_bpy_objects)
        ctx.add("PlainBox", _FakeBrep(recipe={"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0}))
        ctx.add("NoRecipe", _FakeBrep(recipe=None))
        ctx.add("Shell", _FakeBrep(recipe={
            "kind": "shell", "a": {"kind": "box"}, "remove": [1], "thickness": 1.0
        }))

        # Non-shelled solid refused cleanly
        _, msg, done = self._drive(self.env.ShellCmd, ["EditThickness", "0.5"], ctx, select=["PlainBox"])
        self.assertTrue(done)
        self.assertIn("not created by Shell", msg)
        self.assertIsNotNone(ctx.geom_by_name("PlainBox"))
        self.assertEqual(ctx.added, [])
        self.assertEqual(ctx.model.removed_ids, [])

        # Recipe-less object refused cleanly
        _, msg, done = self._drive(self.env.ShellCmd, ["EditThickness", "0.5"], ctx, select=["NoRecipe"])
        self.assertTrue(done)
        self.assertIn("not created by Shell", msg)
        self.assertIsNotNone(ctx.geom_by_name("NoRecipe"))
        self.assertEqual(ctx.added, [])

        # Non-positive thickness refused cleanly
        _, msg, done = self._drive(self.env.ShellCmd, ["EditThickness", "-1"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("positive", msg)
        self.assertIsNotNone(ctx.geom_by_name("Shell"))
        self.assertEqual(ctx.added, [])

        # Option Thickness=-2 refused immediately via Rust validation
        cmd, msg, done = self._drive(self.env.ShellCmd, ["Thickness=-2"], ctx, select=["Shell"])
        self.assertFalse(done)
        self.assertIn("positive", msg)
        self.assertEqual(cmd.opt["Thickness"], 1.0)

        # Kernel failure (wall too thick) leaves input untouched
        self.env.occt_fail["msg"] = "a 50 wall is too thick"
        _, msg, done = self._drive(self.env.ShellCmd, ["EditThickness", "50"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("too thick", msg)
        self.assertIsNotNone(ctx.geom_by_name("Shell"))
        self.assertEqual(ctx.added, [])
        self.env.occt_fail["msg"] = None

        # Non-airtight replay result refused by name without document mutation
        self.env.occt_fail["airtight"] = False
        _, msg, done = self._drive(self.env.ShellCmd, ["EditThickness", "0.5"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("not a closed solid", msg)
        self.assertIsNotNone(ctx.geom_by_name("Shell"))
        self.assertEqual(ctx.added, [])
        self.env.occt_fail["airtight"] = True

        # Missing OCCT kernel refused by name without document mutation
        self.env.occt_fail["missing"] = True
        _, msg, done = self._drive(self.env.ShellCmd, ["EditThickness", "0.5"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("OCCT kernel", msg)
        self.assertIsNotNone(ctx.geom_by_name("Shell"))
        self.assertEqual(ctx.added, [])
        self.env.occt_fail["missing"] = False

    def test_normal_shell_flow_preserved(self):
        ctx = _FakeCtx(self.env.fake_bpy_objects)
        ctx.add("B", _FakeBrep(recipe={"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0}))
        cmd, _, done = self._drive(self.env.ShellCmd, [], ctx, select=["B"])
        self.assertFalse(done)
        ans = cmd.pick_face("B", 2, (2, 2, 3), ctx)
        self.assertEqual(ans, ("1 face(s) picked -- press Enter when done", False))
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done, msg)
        self.assertIn("Created", msg)
        self.assertEqual(len(self.env.shell_calls), 1)
        self.assertEqual(self.env.shell_calls[0][3], [2])

    def test_offsetsrf_through_point_uses_rust_preserves_sticky_and_refuses_zero(self):
        ctx = _FakeCtx(self.env.fake_bpy_objects)
        ctx.add("S", _FakeBrep(surface=_FakePlanarSurface(z=0.0), single_surface=True))
        self.env.OffsetSrfCmd._sticky_distance[0] = 2.0

        # Off-edge point (9, 9, -1.5) -> signed normal projection is -1.5, sticky Distance stays 2.0
        _, msg, done = self._drive(
            self.env.OffsetSrfCmd, ["ThroughPoint", "9,9,-1.5"], ctx, select=["S"]
        )
        self.assertTrue(done, msg)
        self.assertEqual(self.env.offset_calls[-1][0], "solid")
        self.assertAlmostEqual(self.env.offset_calls[-1][2], -1.5, places=12)
        self.assertEqual(self.env.OffsetSrfCmd._sticky_distance[0], 2.0)
        self.assertEqual(ctx.undo.records, ["OffsetSrf"])
        self.assertEqual(len(ctx.model.removed_ids), 1)

        # Solid=No path through point
        ctx2 = _FakeCtx(self.env.fake_bpy_objects)
        ctx2.add("S2", _FakeBrep(surface=_FakePlanarSurface(z=0.0), single_surface=True))
        _, msg, done = self._drive(
            self.env.OffsetSrfCmd, ["Solid=No", "ThroughPoint", "2,2,2.5"], ctx2, select=["S2"]
        )
        self.assertTrue(done, msg)
        self.assertEqual(self.env.offset_calls[-1][0], "surface")
        self.assertAlmostEqual(self.env.offset_calls[-1][2], 2.5, places=12)
        self.assertEqual(self.env.OffsetSrfCmd._sticky_distance[0], 2.0)

        # Point on surface refused by name with zero document change
        ctx3 = _FakeCtx(self.env.fake_bpy_objects)
        ctx3.add("S3", _FakeBrep(surface=_FakePlanarSurface(z=0.0), single_surface=True))
        _, msg, done = self._drive(
            self.env.OffsetSrfCmd, ["ThroughPoint", "2,2,0"], ctx3, select=["S3"]
        )
        self.assertTrue(done)
        self.assertIn("lies on the surface", msg)
        self.assertIsNotNone(ctx3.geom_by_name("S3"))
        self.assertEqual(ctx3.added, [])

        # Choosing ThroughPoint before selecting a surface is refused without activating the mode
        cmd0, msg0, done0 = self._drive(self.env.OffsetSrfCmd, ["ThroughPoint"], ctx3)
        self.assertFalse(done0)
        self.assertIn("first", msg0)
        self.assertEqual(cmd0.active_modes(), set())

    def test_offsetsrf_polysurface_command_wiring_options_refusal_and_undo(self):
        # 1. Exact polysurface/solid offset records durable "offset" recipe and single Undo
        ctx = _FakeCtx(self.env.fake_bpy_objects)
        box_recipe = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}
        ctx.add("Box1", _FakeBrep(recipe=box_recipe, single_surface=False))
        self.env.OffsetSrfCmd._sticky_distance[0] = 1.0

        _, msg, done = self._drive(self.env.OffsetSrfCmd, [""], ctx, select=["Box1"])
        self.assertTrue(done, msg)
        self.assertIn("Created", msg)
        self.assertEqual(ctx.undo.records, ["OffsetSrf"])
        self.assertEqual(len(ctx.model.removed_ids), 1)
        self.assertEqual(len(self.env.replayed_recipes), 1)
        rec = self.env.replayed_recipes[-1]
        self.assertEqual(rec["kind"], "offset")
        self.assertEqual(rec["a"], box_recipe)
        self.assertAlmostEqual(rec["distance"], 1.0, places=12)
        self.assertTrue(rec["solid"])

        # 2. FlipAll negates distance and DeleteInput=No preserves input
        ctx2 = _FakeCtx(self.env.fake_bpy_objects)
        ctx2.add("Box2", _FakeBrep(recipe=box_recipe, single_surface=False))
        _, msg2, done2 = self._drive(
            self.env.OffsetSrfCmd,
            ["DeleteInput=No", "Solid=No", "FlipAll", ""],
            ctx2,
            select=["Box2"],
        )
        self.assertTrue(done2, msg2)
        self.assertIsNotNone(ctx2.geom_by_name("Box2"))
        self.assertEqual(ctx2.model.removed_ids, [])
        self.assertAlmostEqual(self.env.replayed_recipes[-1]["distance"], -1.0, places=12)
        self.assertFalse(self.env.replayed_recipes[-1]["solid"])

        # 3. Corner=Round remains refused by name
        ctx3 = _FakeCtx(self.env.fake_bpy_objects)
        ctx3.add("Box3", _FakeBrep(recipe=box_recipe, single_surface=False))
        cmd3, msg3, done3 = self._drive(
            self.env.OffsetSrfCmd, ["Corner=Round"], ctx3, select=["Box3"]
        )
        self.assertFalse(done3)
        self.assertIn("Corner", msg3)
        self.assertIn("not implemented", msg3)
        self.assertEqual(cmd3.opt["Corner"], "Sharp")

        # 4. Proxy-only brep (no master / no recipe) is refused by name with zero mutation
        ctx4 = _FakeCtx(self.env.fake_bpy_objects)
        ctx4.add("ProxyBrep", _FakeBrep(recipe=None, single_surface=False))
        _, msg4, done4 = self._drive(self.env.OffsetSrfCmd, [""], ctx4, select=["ProxyBrep"])
        self.assertTrue(done4)
        self.assertIn("proxy-only", msg4)
        self.assertIsNotNone(ctx4.geom_by_name("ProxyBrep"))
        self.assertEqual(ctx4.added, [])
        self.assertEqual(ctx4.model.removed_ids, [])


class OffsetPolysurfacePlanNativeTests(unittest.TestCase):
    def setUp(self):
        native_offset_shell._reset_for_tests()

    def test_plan_offset_polysurface_parity_and_refusals(self):
        before = native_offset_shell._native_calls
        d, thick, closed = native_offset_shell.plan_offset_polysurface(
            1.0, solid=True, corner="Sharp", is_closed_input=True, tolerance=1e-6
        )
        self.assertEqual(native_offset_shell._native_calls, before + 1)
        self.assertAlmostEqual(d, 1.0, places=12)
        self.assertFalse(thick)
        self.assertTrue(closed)

        d2, thick2, closed2 = native_offset_shell.plan_offset_polysurface(
            1.0, solid=True, corner="Sharp", is_closed_input=False, tolerance=1e-6
        )
        self.assertAlmostEqual(d2, 1.0, places=12)
        self.assertTrue(thick2)
        self.assertTrue(closed2)

        d3, thick3, closed3 = native_offset_shell.plan_offset_polysurface(
            -0.5, solid=False, corner="Sharp", is_closed_input=False, tolerance=1e-6
        )
        self.assertAlmostEqual(d3, -0.5, places=12)
        self.assertFalse(thick3)
        self.assertFalse(closed3)

        with self.assertRaisesRegex(ValueError, "Corner=Round"):
            native_offset_shell.plan_offset_polysurface(
                1.0, solid=True, corner="Round", is_closed_input=True, tolerance=1e-6
            )
        with self.assertRaisesRegex(ValueError, "zero"):
            native_offset_shell.plan_offset_polysurface(
                0.0, solid=True, corner="Sharp", is_closed_input=True, tolerance=1e-6
            )


try:
    import OCP.BRepOffset  # noqa: F401
    _HAVE_OCP = True
except ImportError:
    _HAVE_OCP = False


@unittest.skipUnless(_HAVE_RHINO3DM and _HAVE_OCP, "requires rhino3dm and OCP")
class OffsetPolysurfaceExactOCCTTests(unittest.TestCase):
    """Exact OCCT + rhino3dm verification for #464 acceptance criteria."""

    @staticmethod
    def _replay_for_test(occt_mod, recipe):
        """Test-only OCP replay helper when narwhal_geometry_core is absent on host."""
        from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut
        from OCP.BRepPrimAPI import BRepPrimAPI_MakeBox, BRepPrimAPI_MakeCylinder
        from OCP.gp import gp_Ax2, gp_Dir, gp_Pnt

        kind = recipe["kind"]
        if kind == "box":
            return BRepPrimAPI_MakeBox(
                float(recipe["dx"]), float(recipe["dy"]), float(recipe["dz"])
            ).Shape()
        if kind == "cylinder":
            r = float(recipe["radius"])
            h = float(recipe["height"])
            xform = recipe.get("xform")
            tx, ty, tz = (
                (float(xform[3]), float(xform[7]), float(xform[11]))
                if xform and len(xform) == 16
                else (0.0, 0.0, 0.0)
            )
            return BRepPrimAPI_MakeCylinder(
                gp_Ax2(gp_Pnt(tx, ty, tz), gp_Dir(0, 0, 1)), r, h
            ).Shape()
        if kind == "boolean" and recipe["op"] == "DIFFERENCE":
            a = OffsetPolysurfaceExactOCCTTests._replay_for_test(occt_mod, recipe["a"])
            b = OffsetPolysurfaceExactOCCTTests._replay_for_test(occt_mod, recipe["b"])
            return BRepAlgoAPI_Cut(a, b).Shape()
        if kind == "offset":
            base = OffsetPolysurfaceExactOCCTTests._replay_for_test(occt_mod, recipe["a"])
            return occt_mod.offset_shape(
                base, float(recipe["distance"]), solid=bool(recipe.get("solid", False))
            )
        raise AssertionError(f"unexpected test recipe kind: {kind!r}")

    def test_exact_box_drilled_hole_open_shell_and_save_reload_replay(self):
        import tempfile
        import rhino3dm as r3
        from OCP.BRepAdaptor import BRepAdaptor_Surface
        from OCP.BRepBuilderAPI import BRepBuilderAPI_Sewing
        from OCP.BRepGProp import BRepGProp
        from OCP.BRepPrimAPI import BRepPrimAPI_MakeBox, BRepPrimAPI_MakeCylinder
        from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut
        from OCP.GeomAbs import GeomAbs_Cylinder
        from OCP.GProp import GProp_GProps
        from OCP.TopAbs import TopAbs_FACE
        from OCP.TopExp import TopExp_Explorer
        from OCP.TopoDS import TopoDS
        from OCP.gp import gp_Ax2, gp_Dir, gp_Pnt
        from narwhal3d import kernel
        from narwhal3d.kernel import occt_backend as occt

        def _ocp_volume(sh):
            props = GProp_GProps()
            BRepGProp.VolumeProperties_s(sh, props)
            return float(props.Mass())

        # 1. 10x10x10 box offset outward by +1 (sharp corner mode) -> 12x12x12 solid, 6 PLANEs
        box = BRepPrimAPI_MakeBox(10.0, 10.0, 10.0).Shape()
        out_box = occt.offset_shape(box, 1.0, solid=True)
        self.assertTrue(occt.is_airtight(out_box))
        self.assertTrue(occt.is_valid(out_box))
        self.assertEqual(occt.face_types(out_box), {"PLANE": 6})
        self.assertAlmostEqual(_ocp_volume(out_box), 12.0 ** 3, delta=1e-9)

        # 2. Box with drilled cylinder hole (r=2.0) offset outward by +0.5 -> 1 CYLINDER r=1.5
        cyl = BRepPrimAPI_MakeCylinder(
            gp_Ax2(gp_Pnt(5.0, 5.0, -1.0), gp_Dir(0, 0, 1)), 2.0, 12.0
        ).Shape()
        drilled = BRepAlgoAPI_Cut(box, cyl).Shape()
        out_drilled = occt.offset_shape(drilled, 0.5, solid=True)
        self.assertTrue(occt.is_airtight(out_drilled))
        self.assertTrue(occt.is_valid(out_drilled))
        self.assertEqual(occt.face_types(out_drilled), {"PLANE": 6, "CYLINDER": 1})
        cyl_radii = []
        exp = TopExp_Explorer(out_drilled, TopAbs_FACE)
        while exp.More():
            ad = BRepAdaptor_Surface(TopoDS.Face(exp.Current()), True)
            if ad.GetType() == GeomAbs_Cylinder:
                cyl_radii.append(ad.Cylinder().Radius())
            exp.Next()
        self.assertEqual(len(cyl_radii), 1)
        self.assertAlmostEqual(cyl_radii[0], 1.5, delta=1e-9)
        expected_drilled_vol = 11.0 ** 3 - math.pi * (1.5 ** 2) * 11.0
        self.assertAlmostEqual(_ocp_volume(out_drilled), expected_drilled_vol, delta=1e-9)

        # 3. Open 5-face polysurface: Solid=True -> thickened solid (vol 584); Solid=False -> open
        sew = BRepBuilderAPI_Sewing(1e-6)
        exp2 = TopExp_Explorer(box, TopAbs_FACE)
        while exp2.More():
            f = TopoDS.Face(exp2.Current())
            props = GProp_GProps()
            BRepGProp.SurfaceProperties_s(f, props)
            if abs(props.CentreOfMass().Z() - 10.0) > 1e-3:
                sew.Add(f)
            exp2.Next()
        sew.Perform()
        open_box = sew.SewedShape()
        thick_open = occt.offset_shape(open_box, 1.0, solid=True)
        self.assertTrue(occt.is_airtight(thick_open))
        self.assertAlmostEqual(_ocp_volume(thick_open), 12.0 * 12.0 * 11.0 - 1000.0, delta=1e-9)
        shell_open = occt.offset_shape(open_box, 1.0, solid=False)
        self.assertTrue(occt.is_valid(shell_open))
        self.assertFalse(occt.is_airtight(shell_open))

        # 4. Self-intersecting / collapsing offset (box -6) refused with KernelError
        with self.assertRaises(occt.KernelError):
            occt.offset_shape(box, -6.0, solid=True)

        # 5. Save, reload, rehydrate, and offset again using bridge.offset_polysurface_occt
        from narwhal3d import bridge

        def _test_from_recipe(rec):
            return self._replay_for_test(occt, rec)

        with patch.object(occt, "from_recipe", side_effect=_test_from_recipe):
            box_brep = r3.Brep.CreateFromBox(
                r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(10, 10, 10)))
            )
            kernel.record_recipe(box_brep, {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0})
            kernel.register_master(box_brep, box)

            off1 = bridge.offset_polysurface_occt(box_brep, 1.0, solid=True)
            rec1 = kernel.recipe_of(off1)
            self.assertIsNotNone(rec1)
            self.assertEqual(rec1.get("kind"), "offset")

            with tempfile.TemporaryDirectory() as td:
                path = os.path.join(td, "offset_roundtrip.3dm")
                f3 = r3.File3dm()
                f3.Objects.AddBrep(off1)
                f3.Write(path, 8)
                back = r3.File3dm.Read(path)
                geoms = [o.Geometry for o in back.Objects]
                kernel.forget_masters()
                restored, lost = bridge.rehydrate_document(geoms)
                self.assertEqual((restored, lost), (1, 0))
                reloaded = geoms[0]
                m1 = kernel.master_of(reloaded)
                self.assertIsNotNone(m1)
                self.assertAlmostEqual(_ocp_volume(m1), 1728.0, delta=1e-9)

                # Offset again after reload -> 13x13x13 solid (vol 2197)
                off2 = bridge.offset_polysurface_occt(reloaded, 0.5, solid=True)
                m2 = kernel.master_of(off2)
                self.assertIsNotNone(m2)
                self.assertEqual(occt.face_types(m2), {"PLANE": 6})
                self.assertAlmostEqual(_ocp_volume(m2), 13.0 ** 3, delta=1e-9)
                self.assertTrue(occt.is_airtight(m2))

            # 6. Proxy-only brep (no master, no recipe) refused by name
            proxy_only = r3.Brep.CreateFromBox(
                r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(2, 2, 2)))
            )
            with patch.object(bridge, "record_exact_recipe", return_value=False):
                with self.assertRaisesRegex(ValueError, "proxy-only"):
                    bridge.offset_polysurface_occt(proxy_only, 1.0, solid=True)


if __name__ == "__main__":
    unittest.main(verbosity=2)
