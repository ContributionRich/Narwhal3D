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

        # Unimplemented dot modifiers stay refused
        self.assertEqual(gumball.drag_mode(gumball.EXTRUDE_HANDLE, ctrl=True), gumball.EXTRUDE_OPEN)
        self.assertFalse(gumball.mode_is_implemented(gumball.EXTRUDE_OPEN))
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
        rotate_lines = gumball.tooltip(gumball.ROTATE)
        self.assertTrue(
            any("not implemented" in line.lower() for line in rotate_lines),
            f"expected unimplemented tooltip for ROTATE: {rotate_lines}",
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

        # Outward Move-2D plane Ctrl drag -> UNION
        res, _occt, _ = self._run_bridge_extrude(
            box, (0.0, 0.0, 1.0), 4.0, part=("face", 1),
            mode=gumball.EXTRUDE_PLANE, source=("master", shape), base_recipe=base
        )
        self.assertEqual(res["recipe"]["kind"], "boolean")
        self.assertEqual(res["recipe"]["op"], "UNION")
        self.assertEqual(res["recipe"]["a"], base)
        self.assertEqual(res["recipe"]["b"]["kind"], "prism")
        self.assertEqual(res["recipe"]["b"]["dir"], [0.0, 0.0, 4.0])
        self.assertTrue(res["recipe"]["b"]["solid"])

        # Inward Move-2D plane Ctrl drag -> DIFFERENCE
        res_in, _, _ = self._run_bridge_extrude(
            box, (0.0, 0.0, 1.0), -2.5, part=("face", 1),
            mode=gumball.EXTRUDE_PLANE, source=("master", shape), base_recipe=base
        )
        self.assertEqual(res_in["recipe"]["op"], "DIFFERENCE")
        self.assertEqual(res_in["recipe"]["b"]["dir"], [0.0, 0.0, -2.5])

        # Plane normal in the face's plane -> refused
        with self.assertRaisesRegex(ValueError, "lies in the face's plane"):
            self._run_bridge_extrude(
                box, (1.0, 0.0, 0.0), 3.0, part=("face", 1),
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

        # Solid=True -> nested UNION of per-face prisms
        res, _, _ = self._run_bridge_extrude(
            open_poly, (0.0, 0.0, 1.0), 5.0, part=None, solid=True,
            mode=gumball.EXTRUDE_AXIS, source=("master", open_shape), base_recipe=base
        )
        recipe = res["recipe"]
        self.assertEqual(recipe["kind"], "boolean")
        self.assertEqual(recipe["op"], "UNION")
        self.assertEqual(recipe["b"]["kind"], "prism")
        self.assertEqual(recipe["b"]["a"], {"kind": "face", "a": base, "index": 3})
        self.assertEqual(recipe["b"]["dir"], [0.0, 0.0, 5.0])
        self.assertEqual(recipe["a"]["kind"], "boolean")
        self.assertEqual(recipe["a"]["a"]["a"], {"kind": "face", "a": base, "index": 1})
        self.assertEqual(recipe["a"]["b"]["a"], {"kind": "face", "a": base, "index": 2})

        # Solid=False -> open prism recipe
        res_open, _, _ = self._run_bridge_extrude(
            open_poly, (0.0, 0.0, 1.0), 5.0, part=None, solid=False,
            mode=gumball.EXTRUDE_AXIS, source=("master", open_shape), base_recipe=base
        )
        self.assertEqual(
            res_open["recipe"],
            {"kind": "prism", "a": base, "dir": [0.0, 0.0, 5.0], "both": False, "solid": False},
        )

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
                open_poly, (0.0, 0.0, 1.0), 5.0, part=None, solid=True,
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


if __name__ == "__main__":
    unittest.main(verbosity=2)
