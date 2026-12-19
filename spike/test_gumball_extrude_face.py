"""Tests for Rust-backed Gumball Extrude Face and whole-polysurface extrusion.

Covers:
1. Required Rust C ABI (`narwhal_pure_core_gumball_drag_mode_v1`,
   `narwhal_pure_core_plan_face_extrude_v1`,
   `narwhal_pure_core_plan_polysurface_extrude_v1`) and `narwhal3d.native_gumball_extrude`
   with zero Python fallback.
2. `narwhal3d.gumball` drag-mode routing (`PLANE+Ctrl -> EXTRUDE_PLANE`,
   `SCALE+Ctrl -> EXTRUDE_SCALE`, `ROTATE+Ctrl -> EXTRUDE` still refused).
3. `narwhal3d.bridge.gumball_extrude` exact recipe construction and refusal rules
   for Move-2D plane Ctrl-drag, Scale Ctrl-drag, open whole-polysurface extrusion,
   closed-solid refusal, and bare triangulated display-proxy refusal.
4. `narwhal3d.extrude_preview.prepare` open-polysurface support vs closed-solid
   refusal, plus tooltip accuracy for implemented vs unimplemented Ctrl modes.

Runs identically on Windows (without `rhino3dm`/`OCP`/`bpy`) and Linux CI
(`PURE_SUITES`, with `rhino3dm` installed).
"""
from __future__ import annotations

import ast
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

from narwhal3d import gumball, native_gumball_extrude  # noqa: E402

try:
    import rhino3dm as _REAL_R3
    _HAVE_RHINO3DM = True
except ImportError:
    _REAL_R3 = None
    _HAVE_RHINO3DM = False


class _FakeCurve:
    def __init__(self, closed=True):
        self.IsClosed = closed
        self.IsValid = True


class _FakeSurface:
    pass


class _FakeExtrusion:
    pass


class _FakeBrep:
    def __init__(self, face_count=1, is_solid=False):
        self.Faces = [object() for _ in range(face_count)]
        self.IsSolid = is_solid


def _make_fake_r3():
    mod = types.ModuleType("rhino3dm")
    mod.Curve = _FakeCurve
    mod.Surface = _FakeSurface
    mod.Extrusion = _FakeExtrusion
    mod.Brep = _FakeBrep
    mod.PolyCurve = type("_FakePolyCurve", (_FakeCurve,), {})
    mod.Point3d = lambda x, y, z: types.SimpleNamespace(X=x, Y=y, Z=z)
    mod.Vector3d = lambda x, y, z: types.SimpleNamespace(X=x, Y=y, Z=z)
    mod.Transform = type("_FakeTransform", (), {})
    return mod


def _load_module_with_optional_stubs(mod_name, rel_path, stub_names):
    """Load `narwhal3d.<mod_name>` cleanly, binding and restoring any temporary stubs."""
    full_name = f"narwhal3d.{mod_name}"
    if full_name in sys.modules:
        return sys.modules[full_name]
    saved_sys = {}
    saved_pkg = {}
    missing = object()
    try:
        if not _HAVE_RHINO3DM and "rhino3dm" not in sys.modules:
            saved_sys["rhino3dm"] = missing
            sys.modules["rhino3dm"] = _make_fake_r3()
        for name in stub_names:
            if name not in sys.modules:
                saved_sys[name] = missing
                stub = types.ModuleType(name)
                sys.modules[name] = stub
                if name.startswith("narwhal3d."):
                    attr = name.split(".", 1)[1]
                    saved_pkg[attr] = getattr(_pkg, attr, missing)
                    setattr(_pkg, attr, stub)
        spec = importlib.util.spec_from_file_location(full_name, ROOT / rel_path)
        mod = importlib.util.module_from_spec(spec)
        sys.modules[full_name] = mod
        setattr(_pkg, mod_name, mod)
        spec.loader.exec_module(mod)
        return mod
    finally:
        for attr, prev in saved_pkg.items():
            if prev is missing:
                if hasattr(_pkg, attr):
                    delattr(_pkg, attr)
            else:
                setattr(_pkg, attr, prev)
        for name, prev in saved_sys.items():
            if prev is missing:
                sys.modules.pop(name, None)
            else:
                sys.modules[name] = prev


class _FakeOcctShape:
    def __init__(self, faces, airtight=False, solid_count=0, recipe=None):
        self.faces = list(faces)
        self.airtight = airtight
        self.solid_count = solid_count
        self.recipe = recipe


class _FakeOcctBackend:
    """Deterministic exact-recipe OCCT stand-in for isolated boundary testing."""

    def __init__(self, *, make_result_airtight=True, make_result_solid_count=1,
                 from_recipe_error=None):
        self.make_result_airtight = make_result_airtight
        self.make_result_solid_count = make_result_solid_count
        self.from_recipe_error = from_recipe_error
        self.recipes_evaluated = []

    def unique_faces(self, shape):
        return list(shape.faces)

    def is_airtight(self, shape):
        return bool(shape.airtight)

    def solid_count(self, shape):
        return int(shape.solid_count)

    def face_plane(self, face):
        normal = face.get("normal")
        if normal is None:
            return None
        return ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), tuple(normal))

    def face_loops(self, face):
        return face.get("loops", [[{"kind": "line", "a": [0, 0, 0], "b": [1, 0, 0]}]])

    def from_recipe(self, recipe):
        self.recipes_evaluated.append(recipe)
        if self.from_recipe_error is not None:
            raise RuntimeError(self.from_recipe_error)
        return _FakeOcctShape(
            faces=[{"normal": (0.0, 0.0, 1.0)}],
            airtight=self.make_result_airtight,
            solid_count=self.make_result_solid_count,
            recipe=recipe,
        )


class GumballExtrudeNativeTests(unittest.TestCase):
    def setUp(self):
        native_gumball_extrude._reset_cache_for_tests()

    def tearDown(self):
        native_gumball_extrude._reset_cache_for_tests()

    def test_drag_mode_routes_through_rust_for_all_handles(self):
        before = native_gumball_extrude.native_call_count()

        # New Ctrl extrude modes implemented by issue #70
        self.assertEqual(gumball.drag_mode(gumball.PLANE, ctrl=True), gumball.EXTRUDE_PLANE)
        self.assertTrue(gumball.mode_is_implemented(gumball.EXTRUDE_PLANE))

        self.assertEqual(gumball.drag_mode(gumball.SCALE, ctrl=True), gumball.EXTRUDE_SCALE)
        self.assertTrue(gumball.mode_is_implemented(gumball.EXTRUDE_SCALE))

        # Existing Ctrl move arrow extrude preserved
        self.assertEqual(gumball.drag_mode(gumball.MOVE, ctrl=True), gumball.EXTRUDE_AXIS)
        self.assertTrue(gumball.mode_is_implemented(gumball.EXTRUDE_AXIS))

        # Rotate+Ctrl ("straight loft between angles") explicitly stays refused
        self.assertEqual(gumball.drag_mode(gumball.ROTATE, ctrl=True), gumball.EXTRUDE)
        self.assertFalse(gumball.mode_is_implemented(gumball.EXTRUDE))
        msg = gumball.mode_not_implemented_message(gumball.EXTRUDE, gumball.ROTATE)
        self.assertIn("not implemented yet", msg)
        self.assertIn("Rotate", msg)

        # Dot modifiers: Ctrl Open Extrude is implemented (#347); Shift Both Sides stays refused
        self.assertEqual(gumball.drag_mode(gumball.EXTRUDE_HANDLE, ctrl=True), gumball.EXTRUDE_OPEN)
        self.assertTrue(gumball.mode_is_implemented(gumball.EXTRUDE_OPEN))
        self.assertEqual(gumball.drag_mode(gumball.EXTRUDE_HANDLE, shift=True), gumball.EXTRUDE_BOTH)
        self.assertFalse(gumball.mode_is_implemented(gumball.EXTRUDE_BOTH))
        self.assertEqual(gumball.drag_mode(gumball.EXTRUDE_HANDLE), gumball.EXTRUDE_AXIS)

        # Plain and Shift modes preserved
        self.assertEqual(gumball.drag_mode(gumball.PLANE), gumball.PLANE)
        self.assertEqual(gumball.drag_mode(gumball.PLANE, shift=True), gumball.SCALE_2D)
        self.assertEqual(gumball.drag_mode(gumball.SCALE), gumball.SCALE)
        self.assertEqual(gumball.drag_mode(gumball.SCALE, shift=True), gumball.SCALE_3D)
        self.assertEqual(gumball.drag_mode(gumball.MOVE), gumball.MOVE)
        self.assertEqual(gumball.drag_mode(gumball.ROTATE), gumball.ROTATE)
        self.assertEqual(gumball.drag_mode(gumball.ORIGIN), gumball.ORIGIN)
        self.assertEqual(gumball.drag_mode(gumball.MENU), gumball.MENU)

        self.assertGreaterEqual(native_gumball_extrude.native_call_count() - before, 15)

        # Tooltips must not report implemented Ctrl extrude modes as "not implemented"
        for implemented_kind in (gumball.MOVE, gumball.PLANE, gumball.SCALE):
            lines = gumball.tooltip(implemented_kind)
            self.assertTrue(
                any("Ctrl" in line and "extrude" in line.lower() for line in lines),
                f"expected Ctrl extrude tooltip for {implemented_kind}: {lines}",
            )
            self.assertFalse(
                any("not implemented" in line.lower() for line in lines),
                f"stale refusal text in tooltip for {implemented_kind}: {lines}",
            )
        plane_lines = gumball.tooltip(gumball.PLANE)
        self.assertTrue(
            any("on the plane" in line.lower() for line in plane_lines),
            f"expected Move-2D Ctrl tooltip to describe in-plane extrusion: {plane_lines}",
        )
        self.assertFalse(
            any("plane normal" in line.lower() for line in plane_lines),
            f"Move-2D Ctrl tooltip must not claim plane-normal extrusion: {plane_lines}",
        )
        rotate_lines = gumball.tooltip(gumball.ROTATE)
        self.assertTrue(
            any("not implemented" in line.lower() for line in rotate_lines),
            f"expected unimplemented tooltip for ROTATE: {rotate_lines}",
        )
        dot_lines = gumball.tooltip(gumball.EXTRUDE_HANDLE)
        self.assertTrue(
            any("Ctrl" in line and "open" in line.lower() and "not implemented" not in line.lower()
                for line in dot_lines),
            f"expected implemented Ctrl open extrude tooltip for EXTRUDE_HANDLE: {dot_lines}",
        )
        self.assertTrue(
            any("Shift" in line and "not implemented" in line.lower() for line in dot_lines),
            f"expected unimplemented Shift Both Sides tooltip for EXTRUDE_HANDLE: {dot_lines}",
        )

    def test_no_python_fallback_when_native_library_missing_or_empty(self):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_gumball_extrude._reset_cache_for_tests()
            with self.assertRaises(native_gumball_extrude.NativeGumballExtrudeError):
                gumball.drag_mode(gumball.PLANE, ctrl=True)
            with self.assertRaises(native_gumball_extrude.NativeGumballExtrudeError):
                native_gumball_extrude.plan_face_extrude(
                    gumball.EXTRUDE_PLANE, (0, 0, 1), (0, 0, 1), 2.0
                )
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "does_not_exist.dll")}):
            native_gumball_extrude._reset_cache_for_tests()
            with self.assertRaises(native_gumball_extrude.NativeGumballExtrudeError):
                native_gumball_extrude.plan_polysurface_extrude(
                    2, False, True, (0, 0, 1), 2.0
                )

    def test_plan_face_extrude_plane_scale_and_refusals(self):
        # EXTRUDE_PLANE outward -> UNION, inward -> DIFFERENCE
        vec, op = native_gumball_extrude.plan_face_extrude(
            gumball.EXTRUDE_PLANE, (0.0, 0.0, 4.0), (0.0, 0.0, 2.0), 3.5
        )
        self.assertAlmostEqual(vec[2], 3.5, places=12)
        self.assertEqual(op, "UNION")

        vec, op = native_gumball_extrude.plan_face_extrude(
            gumball.EXTRUDE_PLANE, (0.0, 0.0, 1.0), (0.0, 0.0, 1.0), -2.25
        )
        self.assertAlmostEqual(vec[2], -2.25, places=12)
        self.assertEqual(op, "DIFFERENCE")

        # In-plane axis refused with InPlaneExtrudeAxisError
        with self.assertRaises(native_gumball_extrude.InPlaneExtrudeAxisError):
            native_gumball_extrude.plan_face_extrude(
                gumball.EXTRUDE_PLANE, (1.0, 0.0, 0.0), (0.0, 0.0, 1.0), 5.0
            )

        # EXTRUDE_SCALE sweeps along face normal even when handle axis is perpendicular
        vec, op = native_gumball_extrude.plan_face_extrude(
            gumball.EXTRUDE_SCALE, (-1.0, 0.0, 0.0), (0.0, 0.0, 1.0), 4.0
        )
        self.assertEqual(vec, (0.0, 0.0, 4.0))
        self.assertEqual(op, "UNION")

        vec, op = native_gumball_extrude.plan_face_extrude(
            gumball.EXTRUDE_SCALE, (-1.0, 0.0, 0.0), (0.0, 0.0, 1.0), -1.5
        )
        self.assertEqual(vec, (0.0, 0.0, -1.5))
        self.assertEqual(op, "DIFFERENCE")

        # Asymmetric tilted face normal (3, 4, 12) (norm 13) with perpendicular handle (4, -3, 0):
        # independent closed-form sweep for d = 6.5 is (6.5 / 13) * (3, 4, 12) = (1.5, 2.0, 6.0).
        vec, op = native_gumball_extrude.plan_face_extrude(
            gumball.EXTRUDE_SCALE, (4.0, -3.0, 0.0), (3.0, 4.0, 12.0), 6.5
        )
        for got, exp in zip(vec, (1.5, 2.0, 6.0)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertEqual(op, "UNION")

        # Oblique EXTRUDE_PLANE axis (3, -4, 12) against tilted normal (0, -1, 1):
        # dot((3/13, -4/13, 12/13), (0, -1/sqrt(2), 1/sqrt(2))) = 16 / (13*sqrt(2)) > 0 -> UNION.
        vec, op = native_gumball_extrude.plan_face_extrude(
            gumball.EXTRUDE_PLANE, (3.0, -4.0, 12.0), (0.0, -1.0, 1.0), 6.5
        )
        for got, exp in zip(vec, (1.5, -2.0, 6.0)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertEqual(op, "UNION")

        # Zero / NaN distance rejected
        for bad_d in (0.0, math.nan, math.inf):
            with self.assertRaises(ValueError):
                native_gumball_extrude.plan_face_extrude(
                    gumball.EXTRUDE_PLANE, (0.0, 0.0, 1.0), (0.0, 0.0, 1.0), bad_d
                )

    def test_plan_polysurface_extrude_strategies_and_refusals(self):
        vec, strat = native_gumball_extrude.plan_polysurface_extrude(
            1, False, True, (0.0, 0.0, 2.0), 5.0
        )
        self.assertEqual((vec, strat), ((0.0, 0.0, 5.0), "single_face"))

        vec, strat = native_gumball_extrude.plan_polysurface_extrude(
            3, False, True, (0.0, 2.0, 0.0), -4.0
        )
        self.assertEqual((vec, strat), ((0.0, -4.0, 0.0), "open_polysurface_solid"))

        vec, strat = native_gumball_extrude.plan_polysurface_extrude(
            3, False, False, (1.0, 0.0, 0.0), 2.5
        )
        self.assertEqual((vec, strat), ((2.5, 0.0, 0.0), "open_polysurface_open"))

        # Asymmetric oblique axis (3, -4, 12) (norm 13) with d = 6.5 -> exact (1.5, -2.0, 6.0)
        vec, strat = native_gumball_extrude.plan_polysurface_extrude(
            5, False, True, (3.0, -4.0, 12.0), 6.5
        )
        for got, exp in zip(vec, (1.5, -2.0, 6.0)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertEqual(strat, "open_polysurface_solid")

        with self.assertRaises(native_gumball_extrude.ClosedSolidPolysurfaceError):
            native_gumball_extrude.plan_polysurface_extrude(
                6, True, True, (0.0, 0.0, 1.0), 5.0
            )

    def test_direct_c_abi_overlap_and_invalid_flag_guards(self):
        native_gumball_extrude._bindings()
        lib = native_gumball_extrude._cache[2]
        fn_mode = lib.narwhal_pure_core_gumball_drag_mode_v1

        aliased = ctypes.c_uint32(0x12345678)
        rc = fn_mode(5, 0, 1, ctypes.byref(aliased), ctypes.byref(aliased))
        self.assertEqual(rc, -1)
        self.assertEqual(aliased.value, 0x12345678)

        out_mode = ctypes.c_uint32(0xCAFE)
        out_impl = ctypes.c_uint32(0xBEEF)
        rc = fn_mode(5, 2, 0, ctypes.byref(out_mode), ctypes.byref(out_impl))
        self.assertEqual(rc, -1)
        self.assertEqual((out_mode.value, out_impl.value), (0xCAFE, 0xBEEF))


class GumballExtrudeBridgeAndPreviewTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.bridge = _load_module_with_optional_stubs(
            "bridge", "narwhal3d/bridge.py", ("bpy",)
        )
        cls.extrude_preview = _load_module_with_optional_stubs(
            "extrude_preview", "narwhal3d/extrude_preview.py", ("bpy",)
        )

    def _run_bridge_extrude(self, geom, axis_dir, distance, *, part=None, solid=True,
                            mode=None, occt_stub=None, source=("master", None),
                            base_recipe=None):
        fake_r3 = _make_fake_r3()
        fake_occt = occt_stub or _FakeOcctBackend()
        fake_kernel = types.SimpleNamespace(recipe_of=lambda _g: base_recipe)
        backed_calls = []

        def fake_occt_backed(shape, recipe):
            backed_calls.append((shape, recipe))
            return {"backed_shape": shape, "recipe": recipe}

        with patch.object(self.bridge, "r3", fake_r3), \
             patch.object(self.bridge, "_occt", return_value=fake_occt), \
             patch.object(self.bridge, "_kernel", return_value=fake_kernel), \
             patch.object(self.bridge, "_subobject_source", return_value=source), \
             patch.object(self.bridge, "occt_backed", side_effect=fake_occt_backed):
            res = self.bridge.gumball_extrude(
                geom, axis_dir, distance, part=part, solid=solid, mode=mode
            )
        return res, fake_occt, backed_calls

    def test_plane_ctrl_extrude_face_builds_exact_union_and_difference_recipes(self):
        box = _FakeBrep(face_count=6, is_solid=True)
        shape = _FakeOcctShape(
            faces=[{"normal": (0.0, 0.0, 1.0), "loops": [[{"kind": "line"}]]}],
            airtight=True,
            solid_count=1,
        )
        base = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}

        # Move-2D XZ plane (normal +Y): cursor drag (3, 99, 4) projects via
        # plane_delta to the in-plane vector (3, 0, 4) with length 5.0.
        in_plane = gumball.plane_delta((0.0, 1.0, 0.0), (0.0, 0.0, 0.0), (3.0, 99.0, 4.0))
        self.assertEqual(in_plane, (3.0, 0.0, 4.0))
        dist = math.sqrt(sum(c * c for c in in_plane))
        res, _occt, _ = self._run_bridge_extrude(
            box, in_plane, dist, part=("face", 1),
            mode=gumball.EXTRUDE_PLANE, source=("master", shape), base_recipe=base
        )
        self.assertEqual(res["recipe"]["kind"], "boolean")
        self.assertEqual(res["recipe"]["op"], "UNION")
        self.assertEqual(res["recipe"]["a"], base)
        self.assertEqual(res["recipe"]["b"]["kind"], "prism")
        for got, exp in zip(res["recipe"]["b"]["dir"], (3.0, 0.0, 4.0)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertTrue(res["recipe"]["b"]["solid"])

        # Inward Move-2D XZ plane drag (-3, 0, -4) -> DIFFERENCE
        res_in, _, _ = self._run_bridge_extrude(
            box, (-3.0, 0.0, -4.0), 5.0, part=("face", 1),
            mode=gumball.EXTRUDE_PLANE, source=("master", shape), base_recipe=base
        )
        self.assertEqual(res_in["recipe"]["op"], "DIFFERENCE")
        for got, exp in zip(res_in["recipe"]["b"]["dir"], (-3.0, 0.0, -4.0)):
            self.assertAlmostEqual(got, exp, places=12)

        # In-plane drag on XY plane (normal +Z) is coplanar with the +Z face -> refused
        xy_delta = gumball.plane_delta((0.0, 0.0, 1.0), (0.0, 0.0, 0.0), (3.0, 4.0, 7.0))
        self.assertEqual(xy_delta, (3.0, 4.0, 0.0))
        with self.assertRaisesRegex(ValueError, "lies in the face's plane"):
            self._run_bridge_extrude(
                box, xy_delta, 5.0, part=("face", 1),
                mode=gumball.EXTRUDE_PLANE, source=("master", shape), base_recipe=base
            )

    def test_scale_ctrl_extrude_face_uses_face_normal_and_refuses_curved_or_curve(self):
        box = _FakeBrep(face_count=6, is_solid=True)
        shape = _FakeOcctShape(
            faces=[
                {"normal": (0.0, 0.0, 1.0), "loops": [[{"kind": "line"}]]},
                {"normal": None},  # curved face
            ],
            airtight=True,
            solid_count=1,
        )
        base = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}

        # Perpendicular X scale handle dragged outward (+3.0) -> +Z UNION
        res, _, _ = self._run_bridge_extrude(
            box, (-1.0, 0.0, 0.0), 3.0, part=("face", 1),
            mode=gumball.EXTRUDE_SCALE, source=("master", shape), base_recipe=base
        )
        self.assertEqual(res["recipe"]["op"], "UNION")
        self.assertEqual(res["recipe"]["b"]["dir"], [0.0, 0.0, 3.0])

        # Inward (-1.5) -> -Z DIFFERENCE
        res_in, _, _ = self._run_bridge_extrude(
            box, (-1.0, 0.0, 0.0), -1.5, part=("face", 1),
            mode=gumball.EXTRUDE_SCALE, source=("master", shape), base_recipe=base
        )
        self.assertEqual(res_in["recipe"]["op"], "DIFFERENCE")
        self.assertEqual(res_in["recipe"]["b"]["dir"], [0.0, 0.0, -1.5])

        # Curved face refused by name
        with self.assertRaisesRegex(ValueError, "CURVED face"):
            self._run_bridge_extrude(
                box, (0.0, 0.0, 1.0), 2.0, part=("face", 2),
                mode=gumball.EXTRUDE_SCALE, source=("master", shape), base_recipe=base
            )

        # Curve refused cleanly by name for EXTRUDE_SCALE
        with self.assertRaisesRegex(ValueError, "scale handle requires a selected planar face"):
            self._run_bridge_extrude(
                _FakeCurve(closed=True), (0.0, 0.0, 1.0), 2.0, part=None,
                mode=gumball.EXTRUDE_SCALE, source=("none", None), base_recipe=None
            )

    def test_whole_polysurface_extrusion_open_solid_open_wire_and_refusals(self):
        open_poly = _FakeBrep(face_count=3, is_solid=False)
        open_shape = _FakeOcctShape(
            faces=[
                {"normal": (0.0, 0.0, 1.0)},
                {"normal": (1.0, 0.0, 0.0)},
                {"normal": (0.0, 1.0, 0.0)},
            ],
            airtight=False,
            solid_count=0,
        )
        base = {"kind": "join", "parts": ["f1", "f2", "f3"]}

        # Solid=True -> nested UNION of per-face prisms along an oblique axis
        # that does not lie in any of the three orthogonal face planes.
        res, _, _ = self._run_bridge_extrude(
            open_poly, (1.0, 1.0, 1.0), math.sqrt(3.0) * 5.0, part=None, solid=True,
            mode=gumball.EXTRUDE_AXIS, source=("master", open_shape), base_recipe=base
        )
        recipe = res["recipe"]
        self.assertEqual(recipe["kind"], "boolean")
        self.assertEqual(recipe["op"], "UNION")
        self.assertEqual(recipe["b"]["kind"], "prism")
        self.assertEqual(recipe["b"]["a"], {"kind": "face", "a": base, "index": 3})
        for got, exp in zip(recipe["b"]["dir"], (5.0, 5.0, 5.0)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertEqual(recipe["a"]["kind"], "boolean")
        self.assertEqual(recipe["a"]["a"]["a"], {"kind": "face", "a": base, "index": 1})
        self.assertEqual(recipe["a"]["b"]["a"], {"kind": "face", "a": base, "index": 2})

        # Degenerate prism refusal: sweeping along +Z lies in face 2's YZ plane
        # -> names face 2 and the specific reason instead of generic refusal.
        with self.assertRaisesRegex(
            ValueError, r"face 2: extrusion direction lies in the face plane"
        ):
            self._run_bridge_extrude(
                open_poly, (0.0, 0.0, 1.0), 5.0, part=None, solid=True,
                mode=gumball.EXTRUDE_AXIS, source=("master", open_shape), base_recipe=base
            )

        # Curved face degenerate prism refusal: when OCCT fails on face 2,
        # names face 2 and tangent/degenerate reason instead of generic refusal.
        curved_open_shape = _FakeOcctShape(
            faces=[
                {"normal": (0.0, 0.0, 1.0)},
                {"normal": None},  # curved face whose prism fails
            ],
            airtight=False,
            solid_count=0,
        )

        class _FailingFace2Occt(_FakeOcctBackend):
            def from_recipe(self, rec):
                if rec.get("kind") == "boolean":
                    raise RuntimeError("native operation was refused")
                if rec.get("kind") == "prism" and rec.get("a") == base:
                    raise RuntimeError("native operation was refused")
                if rec.get("kind") == "prism" and rec.get("a", {}).get("index") == 2:
                    raise RuntimeError("native operation was refused")
                return super().from_recipe(rec)

        with self.assertRaisesRegex(
            ValueError, r"face 2: curved face prism is degenerate / tangent to extrusion direction"
        ):
            self._run_bridge_extrude(
                _FakeBrep(face_count=2, is_solid=False),
                (0.0, 0.0, 1.0), 3.0, part=None, solid=True,
                mode=gumball.EXTRUDE_AXIS, occt_stub=_FailingFace2Occt(),
                source=("master", curved_open_shape), base_recipe=base,
            )

        # Open (solid=False) curved-face failure also names face 2 explicitly.
        with self.assertRaisesRegex(
            ValueError, r"face 2: curved face prism is degenerate / tangent to extrusion direction"
        ):
            self._run_bridge_extrude(
                _FakeBrep(face_count=2, is_solid=False),
                (0.0, 0.0, 1.0), 3.0, part=None, solid=False,
                mode=gumball.EXTRUDE_AXIS, occt_stub=_FailingFace2Occt(),
                source=("master", curved_open_shape), base_recipe=base,
            )

        # Open (solid=False) in-plane planar face refusal runs before OCCT.
        with self.assertRaisesRegex(
            ValueError, r"face 2: extrusion direction lies in the face plane"
        ):
            self._run_bridge_extrude(
                open_poly, (0.0, 0.0, 1.0), 5.0, part=None, solid=False,
                mode=gumball.EXTRUDE_AXIS, source=("master", open_shape), base_recipe=base
            )

        # Solid=False -> open prism recipe along a valid oblique axis
        res_open, _, _ = self._run_bridge_extrude(
            open_poly, (1.0, 1.0, 1.0), math.sqrt(3.0) * 5.0, part=None, solid=False,
            mode=gumball.EXTRUDE_AXIS, source=("master", open_shape), base_recipe=base
        )
        self.assertEqual(res_open["recipe"]["kind"], "prism")
        self.assertEqual(res_open["recipe"]["a"], base)
        self.assertFalse(res_open["recipe"]["both"])
        self.assertFalse(res_open["recipe"]["solid"])
        for got, exp in zip(res_open["recipe"]["dir"], (5.0, 5.0, 5.0)):
            self.assertAlmostEqual(got, exp, places=12)

        # Closed solid refused by name
        closed_box = _FakeBrep(face_count=6, is_solid=True)
        closed_shape = _FakeOcctShape(
            faces=[{"normal": (0.0, 0.0, 1.0)} for _ in range(6)],
            airtight=True,
            solid_count=1,
        )
        with self.assertRaisesRegex(ValueError, "closed solid as a whole polysurface"):
            self._run_bridge_extrude(
                closed_box, (0.0, 0.0, 1.0), 5.0, part=None, solid=True,
                mode=gumball.EXTRUDE_AXIS, source=("master", closed_shape), base_recipe=base
            )

        # Bare triangulated proxy polysurface (no master/recipe) refused cleanly
        with self.assertRaisesRegex(ValueError, "no exact shape"):
            self._run_bridge_extrude(
                open_poly, (0.0, 0.0, 1.0), 5.0, part=None, solid=True,
                mode=gumball.EXTRUDE_AXIS, source=("proxy", None), base_recipe=None
            )

        # Non-airtight result refused without returning proxy
        bad_occt = _FakeOcctBackend(make_result_airtight=False, make_result_solid_count=2)
        with self.assertRaisesRegex(ValueError, "ONE closed solid"):
            self._run_bridge_extrude(
                open_poly, (1.0, 1.0, 1.0), 5.0, part=None, solid=True,
                mode=gumball.EXTRUDE_AXIS, occt_stub=bad_occt,
                source=("master", open_shape), base_recipe=base
            )

        # Balanced pairwise UNION tree stays well under MAX_RECIPE_DEPTH (64) for >=64 faces
        def _recipe_depth(node):
            if not isinstance(node, dict):
                return 0
            child_depths = [
                _recipe_depth(node[k]) for k in ("a", "b") if k in node
            ]
            return 1 + (max(child_depths) if child_depths else 0)

        many_poly = _FakeBrep(face_count=70, is_solid=False)
        many_shape = _FakeOcctShape(
            faces=[{"normal": (0.0, 0.0, 1.0)} for _ in range(70)],
            airtight=False,
            solid_count=0,
        )
        res_many, _, _ = self._run_bridge_extrude(
            many_poly, (0.0, 0.0, 1.0), 2.0, part=None, solid=True,
            mode=gumball.EXTRUDE_AXIS, source=("master", many_shape), base_recipe=base
        )
        self.assertLessEqual(_recipe_depth(res_many["recipe"]), 12)

    def test_extrude_open_curve_surface_and_solid_face_refusal(self):
        fake_r3 = _make_fake_r3()
        fake_occt = _FakeOcctBackend()
        curve = _FakeCurve(closed=True)
        curve_calls = []

        def fake_extrude_curve(c, dist, direction=None, both=False, solid=True):
            curve_calls.append((c, dist, tuple(direction), both, solid))
            return {"kind": "extrusion", "solid": solid}

        with patch.object(self.bridge, "r3", fake_r3), \
             patch.object(self.bridge, "_occt", return_value=fake_occt), \
             patch.object(self.bridge, "profile_normal", return_value=(0.0, 0.0, 1.0)), \
             patch.object(self.bridge, "extrude_curve", side_effect=fake_extrude_curve):
            # Ctrl-drag open extrude passes solid=False for closed planar curve
            res_open = self.bridge.gumball_extrude(
                curve, (0.0, 0.0, 1.0), 5.0, part=None, solid=False,
                mode=gumball.EXTRUDE_AXIS,
            )
            self.assertFalse(res_open["solid"])
            # Direct mode=EXTRUDE_OPEN also forces solid=False
            res_mode = self.bridge.gumball_extrude(
                curve, (0.0, 0.0, 1.0), 5.0, part=None,
                mode=gumball.EXTRUDE_OPEN,
            )
            self.assertFalse(res_mode["solid"])
            # Plain drag passes solid=True for closed planar curve
            res_solid = self.bridge.gumball_extrude(
                curve, (0.0, 0.0, 1.0), 5.0, part=None, solid=True,
                mode=gumball.EXTRUDE_AXIS,
            )
            self.assertTrue(res_solid["solid"])
        self.assertEqual([row[4] for row in curve_calls], [False, False, True])

        # Single planar surface with solid=False delegates to make_extrude_srf(..., solid=False)
        srf = _FakeBrep(face_count=1, is_solid=False)
        srf_shape = _FakeOcctShape(
            faces=[{"normal": (0.0, 0.0, 1.0)}], airtight=False, solid_count=0
        )
        srf_calls = []

        def fake_make_extrude_srf(g, dist, direction=None, both=False, solid=True):
            srf_calls.append((g, dist, tuple(direction), both, solid))
            return {"kind": "prism", "solid": solid}

        with patch.object(self.bridge, "r3", fake_r3), \
             patch.object(self.bridge, "_occt", return_value=fake_occt), \
             patch.object(self.bridge, "_subobject_source", return_value=("master", srf_shape)), \
             patch.object(self.bridge, "make_extrude_srf", side_effect=fake_make_extrude_srf):
            res_srf = self.bridge.gumball_extrude(
                srf, (0.0, 0.0, 1.0), 3.0, part=None, solid=False,
                mode=gumball.EXTRUDE_AXIS,
            )
            self.assertFalse(res_srf["solid"])
        self.assertEqual(len(srf_calls), 1)
        self.assertFalse(srf_calls[0][4])

        # Solid face with solid=False or mode=EXTRUDE_OPEN must be refused by name
        box = _FakeBrep(face_count=6, is_solid=True)
        box_shape = _FakeOcctShape(
            faces=[{"normal": (0.0, 0.0, 1.0), "loops": [[{"kind": "line"}]]}],
            airtight=True,
            solid_count=1,
        )
        base = {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 4.0}
        for kwargs in (
            {"solid": False, "mode": gumball.EXTRUDE_AXIS},
            {"solid": True, "mode": gumball.EXTRUDE_OPEN},
        ):
            occt_spy = _FakeOcctBackend()
            with self.assertRaisesRegex(ValueError, "Open Extrude.*face"):
                self._run_bridge_extrude(
                    box, (0.0, 0.0, 1.0), 5.0, part=("face", 1),
                    occt_stub=occt_spy, source=("master", box_shape),
                    base_recipe=base, **kwargs
                )
            self.assertEqual(occt_spy.recipes_evaluated, [])

    def test_extrude_preview_allows_open_polysurface_and_refuses_closed_solid(self):
        fake_r3 = _make_fake_r3()
        fake_occt = _FakeOcctBackend()

        open_poly = _FakeBrep(face_count=2, is_solid=False)
        open_shape = _FakeOcctShape(
            faces=[
                {"normal": (0.0, 0.0, 1.0), "loops": [[{"kind": "line", "i": 1}]]},
                {"normal": (1.0, 0.0, 0.0), "loops": [[{"kind": "line", "i": 2}]]},
            ],
            airtight=False,
            solid_count=0,
        )
        closed_box = _FakeBrep(face_count=6, is_solid=True)
        closed_shape = _FakeOcctShape(
            faces=[{"normal": (0.0, 0.0, 1.0)} for _ in range(6)],
            airtight=True,
            solid_count=1,
        )

        # Avoid importing numpy when testing the preview refusal/loop collection
        fake_session_calls = []

        def fake_session(polylines, connectors, loops, provisional):
            fake_session_calls.append((polylines, connectors, loops, provisional))
            return types.SimpleNamespace(
                polylines=polylines, connectors=connectors,
                loop_ranges=loops, provisional=provisional,
            )

        saved_r3 = sys.modules.get("rhino3dm")
        sys.modules["rhino3dm"] = fake_r3
        try:
            with patch.object(self.extrude_preview, "Session", side_effect=fake_session), \
                 patch.object(self.bridge, "_occt", return_value=fake_occt), \
                 patch.object(self.bridge, "_occt_operand", side_effect=lambda g: open_shape if g is open_poly else closed_shape), \
                 patch.object(self.bridge, "curve_from_recipe", return_value=_FakeCurve(closed=False)), \
                 patch.object(self.bridge, "_polyline_vertices", return_value=[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]), \
                 patch.object(self.bridge, "_curve_display_points", return_value=[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]), \
                 patch.object(self.bridge, "display_tolerance", return_value=1e-3):
                sess = self.extrude_preview.prepare([(open_poly, None)])
                self.assertEqual(len(sess.polylines), 2)
                self.assertTrue(sess.provisional)

                with self.assertRaisesRegex(self.extrude_preview.PreviewError, "job 1"):
                    self.extrude_preview.prepare([(closed_box, None)])
        finally:
            if saved_r3 is None:
                sys.modules.pop("rhino3dm", None)
            else:
                sys.modules["rhino3dm"] = saved_r3


def _load_real_ui_gumball_drag_fns(env_overrides, extra_names=()):
    """Compile production `_gumball_begin`, `_gumball_update`, and optional helpers from ui.py."""
    ui_path = ROOT / "narwhal3d" / "ui.py"
    tree = ast.parse(ui_path.read_text(encoding="utf-8"), filename=str(ui_path))
    wanted = {"_gumball_begin", "_gumball_update"} | set(extra_names)
    selected = [
        node for node in tree.body
        if isinstance(node, ast.FunctionDef) and node.name in wanted
    ]
    assert {n.name for n in selected} == wanted, (
        f"missing expected functions in ui.py: {wanted - {n.name for n in selected}}"
    )
    mod_ast = ast.Module(body=selected, type_ignores=[])
    ast.fix_missing_locations(mod_ast)
    ns = {"gumball": gumball}
    ns.update(env_overrides)
    exec(compile(mod_ast, str(ui_path), "exec"), ns)
    return ns


class GumballExtrudeUiHeadlessTests(unittest.TestCase):
    """Headless tests of production `ui.py` Move-2D + Ctrl plane-drag mapping."""

    def test_ui_move2d_ctrl_cursor_to_plane_delta_extrude_dir_and_total(self):
        origin = (0.0, 0.0, 0.0)
        plane = types.SimpleNamespace(
            origin=origin,
            xaxis=(1.0, 0.0, 0.0),
            yaxis=(0.0, 1.0, 0.0),
            zaxis=(0.0, 0.0, 1.0),
        )
        area = types.SimpleNamespace(id="area0")
        space = types.SimpleNamespace(region_3d=types.SimpleNamespace())
        region = types.SimpleNamespace(x=10, y=20)
        hit = types.SimpleNamespace(
            kind=gumball.PLANE, axis=1, key="plane_xz", label="Move XZ"
        )

        # Ray-plane hits keyed by region-local cursor coords; includes a deliberate
        # off-plane Y=7.5 component on the dragged point to verify `plane_delta`
        # projects out the normal component.
        ray_hits = {
            (100, 200): (1.0, 0.0, 2.0),
            (130, 240): (4.0, 7.5, 6.0),
        }
        ray_calls = []
        preview_updates = []

        def fake_ray_plane(_space, _region, lx, ly, pt_origin, normal):
            ray_calls.append((lx, ly, pt_origin, normal))
            return ray_hits.get((lx, ly))

        env = {
            "_gumball_enabled": True,
            "_gumball_drag": None,
            "_gumball_drag_strength": 100.0,
            "_gumball_handles": lambda _a, _s, _r: ((origin, plane, 10.0), [hit]),
            "_gumball_pick": lambda handles, _r, _rv3d, _mouse: hit,
            "_extrude_targets": lambda: ("part", ("Box", 1)),
            "_pane_key": lambda _a: "Perspective",
            "_area_by_pane_key": lambda key: (area, space, region) if key == "Perspective" else (None, None, None),
            "selection_names": lambda: ["Box"],
            "_ray_plane_point": fake_ray_plane,
            "_prepare_extrude_preview": lambda st: st.setdefault("preview_prepared", True),
            "_update_extrude_preview": lambda st: preview_updates.append(
                (st.get("extrude_dir"), st.get("total"), st.get("extrude_vec"))
            ),
            "_tag_redraw_viewports": lambda: None,
            "note_user_interaction": lambda: None,
            "redraw_cmdbar": lambda: None,
            "app_state": types.SimpleNamespace(
                log=lambda _msg: None,
                ctx=types.SimpleNamespace(begin_undo=lambda _label: None),
            ),
        }
        ui_ns = _load_real_ui_gumball_drag_fns(env)

        with patch.object(gumball, "pick_scored", return_value=hit):
            started = ui_ns["_gumball_begin"](
                area, space, region, 110, 220, shift=False, ctrl=True
            )
        self.assertTrue(started)
        st = ui_ns["_gumball_drag"]
        self.assertIsNotNone(st)
        self.assertEqual(st["mode"], gumball.EXTRUDE_PLANE)
        self.assertEqual(st["plane_normal"], (0.0, 1.0, 0.0))
        self.assertEqual(st["start_world"], (1.0, 0.0, 2.0))
        self.assertTrue(st["preview_prepared"])

        # Drag cursor to (140, 260) -> region-local (130, 240) -> world (4, 7.5, 6).
        # Projected onto XZ plane (normal +Y): delta = (3, 0, 4), dist = 5, dir = (0.6, 0, 0.8).
        self.assertTrue(ui_ns["_gumball_update"](140, 260))
        self.assertEqual(ray_calls[-1], (130, 240, origin, (0.0, 1.0, 0.0)))
        for got, exp in zip(st["extrude_vec"], (3.0, 0.0, 4.0)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertAlmostEqual(st["total"], 5.0, places=12)
        for got, exp in zip(st["extrude_dir"], (0.6, 0.0, 0.8)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertEqual(len(preview_updates), 1)
        for got, exp in zip(preview_updates[-1][0], (0.6, 0.0, 0.8)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertAlmostEqual(preview_updates[-1][1], 5.0, places=12)

        # Drag strength scales magnitude while keeping the unit extrude_dir unchanged.
        ui_ns["_gumball_drag_strength"] = 50.0
        self.assertTrue(ui_ns["_gumball_update"](140, 260))
        for got, exp in zip(st["extrude_vec"], (1.5, 0.0, 2.0)):
            self.assertAlmostEqual(got, exp, places=12)
        self.assertAlmostEqual(st["total"], 2.5, places=12)
        for got, exp in zip(st["extrude_dir"], (0.6, 0.0, 0.8)):
            self.assertAlmostEqual(got, exp, places=12)

        # Returning to start point sets total=0 without dividing by zero or losing extrude_dir.
        self.assertTrue(ui_ns["_gumball_update"](110, 220))
        self.assertEqual(st["extrude_vec"], (0.0, 0.0, 0.0))
        self.assertEqual(st["total"], 0.0)
        for got, exp in zip(st["extrude_dir"], (0.6, 0.0, 0.8)):
            self.assertAlmostEqual(got, exp, places=12)

    def test_ui_extrude_handle_ctrl_open_extrude_passes_solid_false_and_refuses_face(self):
        origin = (0.0, 0.0, 0.0)
        plane = types.SimpleNamespace(
            origin=origin,
            xaxis=(1.0, 0.0, 0.0),
            yaxis=(0.0, 1.0, 0.0),
            zaxis=(0.0, 0.0, 1.0),
        )
        area = types.SimpleNamespace(id="area0")
        space = types.SimpleNamespace(region_3d=types.SimpleNamespace())
        region = types.SimpleNamespace(x=0, y=0)
        hit = types.SimpleNamespace(
            kind=gumball.EXTRUDE_HANDLE, axis=2, key=(gumball.EXTRUDE_HANDLE, 2), label="Extrude z"
        )
        circle_geom = _FakeCurve(closed=True)
        circle_obj = types.SimpleNamespace(Geometry=circle_geom)
        extrude_calls = []
        logs = []
        undo_begins = []

        def fake_gumball_extrude(geom, drag_dir, d, part=None, solid=True, mode=None):
            extrude_calls.append((geom, tuple(drag_dir), d, part, solid, mode))
            return {"geom": geom, "solid": solid, "d": d}

        def make_env(target_fn):
            return {
                "_gumball_enabled": True,
                "_gumball_drag": None,
                "_gumball_drag_strength": 100.0,
                "GUMBALL_EXTRUDE_LIVE_INTERVAL": 1.0 / 30.0,
                "_gumball_handles": lambda _a, _s, _r: ((origin, plane, 10.0), [hit]),
                "_gumball_pick": lambda handles, _r, _rv3d, _mouse: hit,
                "_project_2d": lambda _r, _rv3d, pt: (pt[0] * 10.0, pt[2] * 10.0),
                "_extrude_targets": target_fn,
                "_document_object": lambda name: circle_obj if name == "Circle" else None,
                "_pane_key": lambda _a: "Front",
                "_area_by_pane_key": lambda key: (area, space, region) if key == "Front" else (None, None, None),
                "selection_names": lambda: ["Circle"],
                "_prepare_extrude_preview": lambda st: st.setdefault("preview_prepared", True),
                "_update_extrude_preview": lambda _st: None,
                "_tag_redraw_viewports": lambda: None,
                "note_user_interaction": lambda: None,
                "redraw_cmdbar": lambda: None,
                "bridge": types.SimpleNamespace(
                    gumball_extrude=fake_gumball_extrude,
                    subobject_parts=lambda _g: {"edges": ()},
                ),
                "app_state": types.SimpleNamespace(
                    log=lambda msg: logs.append(msg),
                    ctx=types.SimpleNamespace(begin_undo=lambda label: undo_begins.append(label)),
                ),
            }

        # 1. Ctrl-drag on Extrude handle with closed circle -> EXTRUDE_OPEN, solid=False
        ui_ns = _load_real_ui_gumball_drag_fns(
            make_env(lambda: ("objects", ["Circle"])),
            extra_names=("_extrude_compute",),
        )
        with patch.object(gumball, "pick_scored", return_value=hit):
            started = ui_ns["_gumball_begin"](
                area, space, region, 0, 0, shift=False, ctrl=True
            )
        self.assertTrue(started)
        st = ui_ns["_gumball_drag"]
        self.assertIsNotNone(st)
        self.assertEqual(st["mode"], gumball.EXTRUDE_OPEN)
        # Drag +50 px along +Z (axis_len=10 over 100 px -> 5.0 world units)
        self.assertTrue(ui_ns["_gumball_update"](0, 50))
        self.assertAlmostEqual(st["total"], 5.0, places=12)
        ui_ns["_extrude_compute"](st, force=True)
        self.assertEqual(len(extrude_calls), 1)
        self.assertFalse(extrude_calls[-1][4], "Ctrl-drag must pass solid=False")
        self.assertEqual(extrude_calls[-1][5], gumball.EXTRUDE_AXIS)

        # 2. Plain drag on Extrude handle (no Ctrl) -> EXTRUDE_AXIS, solid=True
        ui_plain = _load_real_ui_gumball_drag_fns(
            make_env(lambda: ("objects", ["Circle"])),
            extra_names=("_extrude_compute",),
        )
        with patch.object(gumball, "pick_scored", return_value=hit):
            started_plain = ui_plain["_gumball_begin"](
                area, space, region, 0, 0, shift=False, ctrl=False
            )
        self.assertTrue(started_plain)
        st_plain = ui_plain["_gumball_drag"]
        self.assertEqual(st_plain["mode"], gumball.EXTRUDE_AXIS)
        self.assertTrue(ui_plain["_gumball_update"](0, 50))
        ui_plain["_extrude_compute"](st_plain, force=True)
        self.assertEqual(len(extrude_calls), 2)
        self.assertTrue(extrude_calls[-1][4], "Plain drag must keep solid=True")

        # 3. Ctrl-drag on Extrude handle with selected solid face -> refused by name, no drag
        logs.clear()
        undo_begins.clear()
        ui_face = _load_real_ui_gumball_drag_fns(
            make_env(lambda: ("part", ("Box", 1))),
            extra_names=("_extrude_compute",),
        )
        with patch.object(gumball, "pick_scored", return_value=hit):
            handled = ui_face["_gumball_begin"](
                area, space, region, 0, 0, shift=False, ctrl=True
            )
        self.assertTrue(handled)
        self.assertIsNone(ui_face["_gumball_drag"])
        self.assertEqual(undo_begins, [])
        self.assertTrue(
            any("Open Extrude" in msg and "face" in msg for msg in logs),
            f"expected face refusal in log, got: {logs}",
        )


def _real_occt_env():
    if not _HAVE_RHINO3DM:
        return None
    try:
        from narwhal3d import kernel as _kernel
        from narwhal3d.kernel import occt_backend as _occt_backend
    except Exception:  # noqa: BLE001
        return None
    if not _occt_backend.available():
        return None
    bridge_mod = _load_module_with_optional_stubs("bridge", "narwhal3d/bridge.py", ("bpy",))
    return bridge_mod, _kernel, _occt_backend


_REAL_OCCT_ENV = _real_occt_env()


@unittest.skipUnless(_REAL_OCCT_ENV is not None, "rhino3dm/OCP not available on this host")
class GumballExtrudeRealOcctTests(unittest.TestCase):
    """Real-OCCT geometry tests with independently derived closed-form volumes."""

    def test_open_l_channel_polysurface_extrude_exact_volume_and_replay(self):
        bridge, kernel, occt = _REAL_OCCT_ENV
        # Open L-channel of two perpendicular 4x3 faces (area 12 each, total area 24)
        # sharing the edge (4, 0, 0) -> (4, 0, 3):
        #   Face 1: x in [0, 4], y = 0, z in [0, 3]  (normal (0, +/-1, 0))
        #   Face 2: x = 4, y in [0, 4], z in [0, 3]  (normal (+/-1, 0, 0))
        # Built via `bridge.extrude_curve(..., solid=False)` on an open 2-segment polyline.
        # Sweeping by v = (-1, 1, 0) / sqrt(2) * 2 keeps Prism 1 in x + y <= 4 and
        # Prism 2 in x + y >= 4 (disjoint interiors meeting on x + y = 4), so the
        # closed-form solid volume is exactly (12 + 12) * 2 / sqrt(2) = 24 * 2 / sqrt(2).
        profile = _REAL_R3.PolylineCurve([
            _REAL_R3.Point3d(0.0, 0.0, 0.0),
            _REAL_R3.Point3d(4.0, 0.0, 0.0),
            _REAL_R3.Point3d(4.0, 4.0, 0.0),
        ])
        l_channel = bridge.extrude_curve(
            profile, 3.0, direction=(0.0, 0.0, 1.0), solid=False
        )
        in_master = kernel.master_of(l_channel)
        self.assertIsNotNone(in_master)
        self.assertFalse(occt.is_airtight(in_master))
        self.assertEqual(len(occt.unique_faces(in_master)), 2)

        expected_vol = 24.0 * 2.0 / math.sqrt(2.0)  # 33.94112549695428
        out = bridge.gumball_extrude(
            l_channel, (-1.0, 1.0, 0.0), 2.0, part=None, solid=True,
            mode=gumball.EXTRUDE_AXIS,
        )
        master = kernel.master_of(out)
        self.assertIsNotNone(master)
        self.assertTrue(occt.is_airtight(master))
        self.assertEqual(occt.solid_count(master), 1)
        vol = occt.volume(master)
        self.assertLess(abs(vol - expected_vol) / expected_vol, 1e-6)

        recipe = kernel.recipe_of(out)
        self.assertTrue(recipe)
        rebuilt = occt.from_recipe(recipe)
        self.assertTrue(occt.is_airtight(rebuilt))
        self.assertEqual(occt.solid_count(rebuilt), 1)
        rebuilt_vol = occt.volume(rebuilt)
        self.assertLess(abs(rebuilt_vol - expected_vol) / expected_vol, 1e-6)
        self.assertLess(abs(rebuilt_vol - vol) / expected_vol, 1e-9)

        # Sweeping along +Z lies in both faces' planes -> must refuse naming the face.
        with self.assertRaisesRegex(
            ValueError, r"face \d+: extrusion direction lies in the face plane"
        ):
            bridge.gumball_extrude(
                l_channel, (0.0, 0.0, 1.0), 2.0, part=None, solid=True,
                mode=gumball.EXTRUDE_AXIS,
            )

    def test_asymmetric_three_face_polysurface_face_index_replay_and_volume(self):
        bridge, kernel, occt = _REAL_OCCT_ENV
        # Asymmetric 3-segment open staircase polyline with distinct segment lengths
        # (L1=2, L2=5, L3=7) extruded along +Z by height h=3.0 via `bridge.extrude_curve`:
        #   Seg 1: (0,0,0)->(2,0,0), area 6,  normal (0, +/-1, 0)
        #   Seg 2: (2,0,0)->(2,5,0), area 15, normal (+/-1, 0, 0)
        #   Seg 3: (2,5,0)->(9,5,0), area 21, normal (0, +/-1, 0)
        # Sweeping obliquely along axis (3, -4, 12) (norm 13) by distance 6.5 gives
        # displacement v = (1.5, -2.0, 6.0). The sweep-invariant functional
        # f(x, y) = x + 0.75 * y partitions the 3 prisms into strictly disjoint
        # intervals [0, 2], [2, 5.75], and [5.75, 12.75], so the exact closed-form
        # solid volume is 6*2.0 + 15*1.5 + 21*2.0 = 12.0 + 22.5 + 42.0 = 76.5.
        # Because all 3 faces have distinct areas/volumes, any 1-based face-index
        # mismatch in the recipe would change the replayed volume or face count.
        profile = _REAL_R3.PolylineCurve([
            _REAL_R3.Point3d(0.0, 0.0, 0.0),
            _REAL_R3.Point3d(2.0, 0.0, 0.0),
            _REAL_R3.Point3d(2.0, 5.0, 0.0),
            _REAL_R3.Point3d(9.0, 5.0, 0.0),
        ])
        poly = bridge.extrude_curve(
            profile, 3.0, direction=(0.0, 0.0, 1.0), solid=False
        )
        in_master = kernel.master_of(poly)
        self.assertIsNotNone(in_master)
        self.assertFalse(occt.is_airtight(in_master))
        in_faces = occt.unique_faces(in_master)
        self.assertEqual(len(in_faces), 3)

        # Verify 1-based face recipe indices replay the exact intended faces in order.
        in_recipe = kernel.recipe_of(poly)
        self.assertTrue(in_recipe)
        for face_idx, expected_face in enumerate(in_faces, start=1):
            replayed_face = occt.from_recipe(
                {"kind": "face", "a": in_recipe, "index": face_idx}
            )
            replayed_faces = occt.unique_faces(replayed_face)
            self.assertEqual(len(replayed_faces), 1)
            exp_pl = occt.face_plane(expected_face)
            got_pl = occt.face_plane(replayed_faces[0])
            self.assertIsNotNone(exp_pl)
            self.assertIsNotNone(got_pl)
            dot = abs(sum(a * b for a, b in zip(exp_pl[3], got_pl[3])))
            self.assertGreater(dot, 1.0 - 1e-9)

        expected_vol = 76.5
        out = bridge.gumball_extrude(
            poly, (3.0, -4.0, 12.0), 6.5, part=None, solid=True,
            mode=gumball.EXTRUDE_AXIS,
        )
        master = kernel.master_of(out)
        self.assertIsNotNone(master)
        self.assertTrue(occt.is_airtight(master))
        self.assertEqual(occt.solid_count(master), 1)
        vol = occt.volume(master)
        self.assertLess(abs(vol - expected_vol) / expected_vol, 1e-6)
        master_face_count = len(occt.unique_faces(master))

        recipe = kernel.recipe_of(out)
        self.assertTrue(recipe)
        rebuilt = occt.from_recipe(recipe)
        self.assertTrue(occt.is_airtight(rebuilt))
        self.assertEqual(occt.solid_count(rebuilt), 1)
        rebuilt_vol = occt.volume(rebuilt)
        self.assertLess(abs(rebuilt_vol - expected_vol) / expected_vol, 1e-6)
        self.assertLess(abs(rebuilt_vol - vol) / expected_vol, 1e-9)
        self.assertEqual(len(occt.unique_faces(rebuilt)), master_face_count)

    def test_box_planar_face_push_pull_scale_and_plane_exact_volumes_and_replay(self):
        bridge, kernel, occt = _REAL_OCCT_ENV
        # 4 x 3 x 2 box (base volume = 24.0)
        box = bridge.make_box((0.0, 0.0, 0.0), (4.0, 3.0, 0.0), 2.0)
        _src, shape = bridge._subobject_source(box)
        self.assertIsNotNone(shape)
        faces = occt.unique_faces(shape)
        top_idx = None
        for idx, face in enumerate(faces, start=1):
            pl = occt.face_plane(face)
            if pl is not None and pl[3][2] > 0.99:
                top_idx = idx
                break
        self.assertIsNotNone(top_idx, "expected +Z top face on box")

        # 1. EXTRUDE_SCALE outward by +1.5 -> 4 * 3 * (2 + 1.5) = 42.0
        out_up = bridge.gumball_extrude(
            box, (0.0, 0.0, 1.0), 1.5, part=("face", top_idx),
            mode=gumball.EXTRUDE_SCALE,
        )
        m_up = kernel.master_of(out_up)
        self.assertTrue(occt.is_airtight(m_up))
        self.assertEqual(occt.solid_count(m_up), 1)
        self.assertAlmostEqual(occt.volume(m_up), 42.0, places=5)
        r_up = occt.from_recipe(kernel.recipe_of(out_up))
        self.assertTrue(occt.is_airtight(r_up))
        self.assertAlmostEqual(occt.volume(r_up), 42.0, places=5)

        # 2. EXTRUDE_SCALE inward by -0.5 -> 4 * 3 * (2 - 0.5) = 18.0
        out_down = bridge.gumball_extrude(
            box, (0.0, 0.0, 1.0), -0.5, part=("face", top_idx),
            mode=gumball.EXTRUDE_SCALE,
        )
        m_down = kernel.master_of(out_down)
        self.assertTrue(occt.is_airtight(m_down))
        self.assertEqual(occt.solid_count(m_down), 1)
        self.assertAlmostEqual(occt.volume(m_down), 18.0, places=5)
        r_down = occt.from_recipe(kernel.recipe_of(out_down))
        self.assertTrue(occt.is_airtight(r_down))
        self.assertAlmostEqual(occt.volume(r_down), 18.0, places=5)

        # 3. EXTRUDE_PLANE oblique in-plane drag on XZ plane: (3, 0, 4) with d = 2.5
        #    -> displacement (1.5, 0.0, 2.0), Cavalieri prism volume = 12 * 2 = 24,
        #    total airtight union volume = 24 + 24 = 48.0.
        out_plane = bridge.gumball_extrude(
            box, (3.0, 0.0, 4.0), 2.5, part=("face", top_idx),
            mode=gumball.EXTRUDE_PLANE,
        )
        m_plane = kernel.master_of(out_plane)
        self.assertTrue(occt.is_airtight(m_plane))
        self.assertEqual(occt.solid_count(m_plane), 1)
        self.assertAlmostEqual(occt.volume(m_plane), 48.0, places=5)
        r_plane = occt.from_recipe(kernel.recipe_of(out_plane))
        self.assertTrue(occt.is_airtight(r_plane))
        self.assertAlmostEqual(occt.volume(r_plane), 48.0, places=5)

        # 4. EXTRUDE_PLANE coplanar drag in XY plane on +Z top face -> refused cleanly.
        with self.assertRaisesRegex(ValueError, "lies in the face's plane"):
            bridge.gumball_extrude(
                box, (1.0, 1.0, 0.0), 2.0, part=("face", top_idx),
                mode=gumball.EXTRUDE_PLANE,
            )

    def test_ctrl_open_extrude_circle_planar_surface_and_face_refusal_with_replay(self):
        bridge, kernel, occt = _REAL_OCCT_ENV

        # 1. Closed circle r=2 at z=0, open extrude by +5 along Z -> {CYLINDER: 1},
        #    IsSolid False, area 20*pi, recipe records solid=False and replays identically.
        circle = bridge.make_circle((0.0, 0.0, 0.0), 2.0)
        open_cyl = bridge.gumball_extrude(
            circle, (0.0, 0.0, 1.0), 5.0, part=None, solid=False,
            mode=gumball.EXTRUDE_AXIS,
        )
        m_open = kernel.master_of(open_cyl)
        self.assertIsNotNone(m_open)
        self.assertEqual(occt.face_types(m_open), {"CYLINDER": 1})
        self.assertFalse(getattr(open_cyl, "IsSolid", False))
        self.assertFalse(occt.is_airtight(m_open))
        expected_cyl_area = 2.0 * math.pi * 2.0 * 5.0  # 20*pi
        self.assertAlmostEqual(
            occt.mass_properties(m_open, False)["area"], expected_cyl_area, places=5
        )
        rec_open = kernel.recipe_of(open_cyl)
        self.assertIsNotNone(rec_open)
        self.assertIs(rec_open.get("solid"), False)
        rebuilt_open = occt.from_recipe(rec_open)
        self.assertEqual(occt.face_types(rebuilt_open), {"CYLINDER": 1})
        self.assertFalse(occt.is_airtight(rebuilt_open))
        self.assertAlmostEqual(
            occt.mass_properties(rebuilt_open, False)["area"], expected_cyl_area, places=5
        )

        # 2. Same circle without Ctrl (solid=True) -> {CYLINDER: 1, PLANE: 2}, airtight, volume 20*pi
        capped_cyl = bridge.gumball_extrude(
            circle, (0.0, 0.0, 1.0), 5.0, part=None, solid=True,
            mode=gumball.EXTRUDE_AXIS,
        )
        m_capped = kernel.master_of(capped_cyl)
        self.assertEqual(occt.face_types(m_capped), {"CYLINDER": 1, "PLANE": 2})
        self.assertTrue(occt.is_airtight(m_capped))
        self.assertAlmostEqual(occt.volume(m_capped), math.pi * 4.0 * 5.0, places=5)

        # 3. Planar 2x2 surface, open extrude by +3 along Z -> 4 open PLANE side faces,
        #    total area 24, no caps, recipe records solid=False and replays identically.
        square = _REAL_R3.PolylineCurve([
            _REAL_R3.Point3d(0.0, 0.0, 0.0),
            _REAL_R3.Point3d(2.0, 0.0, 0.0),
            _REAL_R3.Point3d(2.0, 2.0, 0.0),
            _REAL_R3.Point3d(0.0, 2.0, 0.0),
            _REAL_R3.Point3d(0.0, 0.0, 0.0),
        ])
        srf = bridge.make_planar_srf([square])[0]
        open_srf = bridge.gumball_extrude(
            srf, (0.0, 0.0, 1.0), 3.0, part=None, solid=False,
            mode=gumball.EXTRUDE_AXIS,
        )
        m_srf = kernel.master_of(open_srf)
        self.assertIsNotNone(m_srf)
        self.assertEqual(occt.face_types(m_srf), {"PLANE": 4})
        self.assertFalse(getattr(open_srf, "IsSolid", False))
        self.assertFalse(occt.is_airtight(m_srf))
        self.assertAlmostEqual(occt.mass_properties(m_srf, False)["area"], 24.0, places=5)
        rec_srf = kernel.recipe_of(open_srf)
        self.assertIsNotNone(rec_srf)
        self.assertIs(rec_srf.get("solid"), False)
        rebuilt_srf = occt.from_recipe(rec_srf)
        self.assertEqual(occt.face_types(rebuilt_srf), {"PLANE": 4})
        self.assertFalse(occt.is_airtight(rebuilt_srf))
        self.assertAlmostEqual(occt.mass_properties(rebuilt_srf, False)["area"], 24.0, places=5)

        # 4. Solid face with open extrude -> refused by name
        box = bridge.make_box((0.0, 0.0, 0.0), (2.0, 2.0, 0.0), 2.0)
        with self.assertRaisesRegex(ValueError, "Open Extrude.*face"):
            bridge.gumball_extrude(
                box, (0.0, 0.0, 1.0), 3.0, part=("face", 1), solid=False,
                mode=gumball.EXTRUDE_AXIS,
            )


class GumballDragMathNativeTests(unittest.TestCase):
    """Live ctypes boundary & fail-closed checks for Rust Gumball drag math (#380)."""

    def test_drag_math_live_round_trips_and_edge_cases(self):
        g, o, x, y, z = gumball, (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)
        p170 = (math.cos(math.radians(170.0)), math.sin(math.radians(170.0)), 0.0)
        m170 = (math.cos(math.radians(-170.0)), math.sin(math.radians(-170.0)), 0.0)
        self.assertAlmostEqual(g.rotate_angle(o, z, p170, m170), math.pi / 9.0, places=12)
        self.assertAlmostEqual(g.rotate_angle(o, z, m170, p170), -math.pi / 9.0, places=12)
        self.assertAlmostEqual(g.scale_factor(o, y, (0.0, 4.0, 0.0), (0.0, -5.0, 0.0)), 1e-4, places=12)
        self.assertAlmostEqual(g.scale_from_distance(10.0, -10.0), 1e-4, places=12)
        self.assertEqual(g.plane_delta(y, (1.0, 2.0, 3.0), (1.0, 50.0, 3.0)), o)
        self.assertAlmostEqual(g.move_distance((0.0, 0.0), (30.0, 40.0), 10.0, (5.0, 5.0), (11.0, 13.0)), 2.0, places=12)
        self.assertEqual(g.translation((0.0, 3.0, 4.0), 10.0), (0.0, 6.0, 8.0))
        self.assertEqual(g.snapped_origin_delta((1.0, 2.0, 3.0), (4.0, 0.0, 5.0)), (3.0, -2.0, 2.0))
        self.assertEqual(g.free_translation((2.0, 1.0, 0.0), (5.0, -1.0, 3.0)), (3.0, -2.0, 3.0))
        self.assertAlmostEqual(g.project_onto_axis((1.0, 1.0, 1.0), (0.0, 0.0, 2.0), (9.0, -5.0, 4.0)), 3.0, places=12)
        self.assertEqual(g.relocate_drag_delta(g.MOVE, (0.0, 2.0, 0.0), (1.0, 2.0, 3.0), (9.0, 7.0, -4.0)), (0.0, 5.0, 0.0))
        self.assertIsNone(g.relocate_drag_delta(g.ROTATE, z, o, x))
        self.assertEqual((g.clamp_drag_strength(-5.0), g.apply_drag_strength((4.0, -8.0, 2.0), 25.0)), (1.0, (1.0, -2.0, 0.5)))
        self.assertEqual(g.scale_axis_direction((1.0, -2.0, 3.0)), (-1.0, 2.0, -3.0))
        self.assertEqual(g.relocated_origin((1.0, 2.0, 3.0), (4.0, -1.0, 0.5)), (5.0, 1.0, 3.5))
        self.assertEqual(g.relocate_offset(x, (0.0, 2.0, 0.0)), (1.0, 2.0, 0.0))
        self.assertTrue(g.is_relocated((0.0, 1e-6, 0.0)))
        self.assertAlmostEqual(g.shift_rotate_angle(math.radians(50.0)), math.radians(45.0), places=12)
        Frame = type("_F", (), {"__init__": lambda s, origin, xaxis, yaxis: s.__dict__.update(origin=origin, xaxis=xaxis, yaxis=yaxis)})
        self.assertAlmostEqual(g.rotate_frame(Frame(o, x, y), z, math.pi / 2.0).xaxis[1], 1.0, places=12)

    def test_missing_or_mismatched_ui_core_fails_closed(self):
        from narwhal3d import native_textfield
        with patch.object(gumball, "_bound", None), patch.object(native_textfield, "_loaded_library", None), \
             patch.dict(os.environ, {"NARWHAL_UI_CORE_LIBRARY": "/nonexistent/narwhal_ui_core.dll"}):
            for fn in (
                lambda: gumball.rotate_angle((0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)),
                lambda: gumball.plane_delta((0.0, 0.0, 1.0), (0.0, 0.0, 0.0), (1.0, 2.0, 3.0)),
                lambda: gumball.scale_factor((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 0.0, 0.0)),
                lambda: gumball.pick_scored([]),
            ):
                self.assertRaises(gumball.GumballNativeError, fn)


if __name__ == "__main__":
    unittest.main(verbosity=2)
