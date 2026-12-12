"""Standalone Rust FFI and command-wiring tests for `Array` typed unit-cell spacing (#466).

Verifies:
1. ``narwhal3d.native_array_linear`` and the C ABI exports in ``narwhal_pure_core``
   (spacing validation, Enter defaults, exact grid offsets, CPlane axes, and
   fail-closed missing/stale native library behavior).
2. Full ``ArrayLinearCmd`` command wiring:
   - Counts ``3x2x1`` with typed ``x=5, y=7`` -> copies at ``x in {0, 5, 10}``,
     ``y in {0, 7}`` (excluding original) within ``1e-12``.
   - Enter at ``Y`` spacing uses ``X`` (width); Enter at ``Z`` spacing uses ``X``
     (width) when ``nx > 1``, or ``Y`` (OURS) when ``nx == 1, ny > 1``; refused
     when ``nx == ny == 1``.
   - Typed ``0`` (and ``|s| <= 1e-12``) refused by name (OURS); negative spacing
     accepted and reverses along CPlane axis (OURS, consistent with picked corners).
   - Picked unit-cell corners continue working identically.
   - Exact CPlane axes preserved (e.g. ``WORLD_FRONT``).
   - Single ``UndoStack.undo`` removes all created copies.

Runnable on Windows without ``rhino3dm``.
"""
from __future__ import annotations

import copy
import importlib.util
import logging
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


native_array_linear = _load_real("native_array_linear", "narwhal3d/native_array_linear.py")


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


class _StubPoint:
    def __init__(self, loc):
        self.Location = _StubPoint3d(loc.X, loc.Y, loc.Z)

    def Duplicate(self):
        return _StubPoint(self.Location)

    def Transform(self, xform):
        self.Location.Transform(xform)
        return True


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


def _load_commands_module(test_case):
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

    r3_stub = types.ModuleType("rhino3dm")
    r3_stub.Point3d = _StubPoint3d
    r3_stub.Point = _StubPoint
    r3_stub.Vector3d = _StubPoint3d
    r3_stub.Transform = _StubTransform
    r3_stub.Curve = object
    r3_stub.Surface = object
    r3_stub.Brep = object
    r3_stub.GeometryBase = object
    r3_stub.File3dm = object
    r3_stub.Group = object
    r3_stub.Plane = object
    r3_stub.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
    r3_stub.ObjectType = types.SimpleNamespace(AnyObject=0)
    _set_mod("rhino3dm", r3_stub)

    bridge_stub = types.ModuleType("narwhal3d.bridge")
    bridge_stub.LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight", "Uniform")
    bridge_stub.NonUniformTransformError = type("NonUniformTransformError", (RuntimeError,), {})
    bridge_stub.transform_geometry = lambda geom, xform: (geom.Transform(xform), geom)[1]
    bridge_stub.note_display_changed = lambda name: None
    _set_mod("narwhal3d.bridge", bridge_stub)

    native_cmd_stub = types.ModuleType("narwhal3d.native_command")
    native_cmd_stub.Unsupported = type("Unsupported", (RuntimeError,), {})
    for attr in (
        "COMMAND_MOVE", "COMMAND_ROTATE", "COMMAND_SCALE", "COMMAND_MIRROR",
        "COMMAND_LINE", "COMMAND_CIRCLE", "COMMAND_COPY", "COMMAND_POINT",
        "COMMAND_DELETE", "COMMAND_HIDE", "COMMAND_LOCK", "COMMAND_SHOW",
        "COMMAND_UNLOCK", "EFFECT_TRANSLATE_OBJECTS", "EFFECT_TRANSFORM_OBJECTS",
        "EFFECT_COPY_TRANSFORMED", "EFFECT_CREATE_LINE", "EFFECT_CREATE_CIRCLE",
        "EFFECT_COPY_OBJECTS", "EFFECT_CREATE_POINT", "EFFECT_DELETE_OBJECTS",
        "EFFECT_HIDE_OBJECTS", "EFFECT_LOCK_OBJECTS", "EFFECT_SHOW_HIDDEN",
        "EFFECT_UNLOCK_LOCKED", "INPUT_TEXT", "INPUT_POINT", "APPLIED",
        "PROMPT", "EFFECT", "DONE",
    ):
        setattr(native_cmd_stub, attr, 1)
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
        "nurbs_data", "gumball", "native_extrude_plan", "native_metadata",
        "native_primitive_modes", "native_project", "native_revolve",
        "native_transform_normal", "model", "divide", "project", "extend",
        "trim", "offset", "intersect", "fillet", "blend", "curve_bool",
        "planar_area", "user_text", "named_cplanes", "isolate_state",
        "layer_states", "alias_table", "document_clipboard", "analysis",
        "state", "surface_commands", "solid_commands", "display_commands",
        "import_commands", "subd_commands", "mesh_commands",
        "drafting_commands", "render_commands", "annotation_commands", "nearest",
    ):
        m = types.ModuleType(f"narwhal3d.{dummy_name}")
        if dummy_name == "state":
            m.app_state = types.SimpleNamespace(log=lambda *_a, **_kw: None)
        elif dummy_name == "gumball":
            m.MODES = ()
        elif dummy_name == "model":
            m.NarwhalModel = object
        elif dummy_name == "user_text":
            m.KEYS = ()
        _set_mod(f"narwhal3d.{dummy_name}", m)

    for real_name, rel in (
        ("cplane", "narwhal3d/cplane.py"),
        ("coords", "narwhal3d/coords.py"),
        ("options", "narwhal3d/options.py"),
        ("grid_settings", "narwhal3d/grid_settings.py"),
        ("selection_state", "narwhal3d/selection_state.py"),
        ("osnap", "narwhal3d/osnap.py"),
        ("undo", "narwhal3d/undo.py"),
    ):
        spec = importlib.util.spec_from_file_location(f"narwhal3d.{real_name}", ROOT / rel)
        mod = importlib.util.module_from_spec(spec)
        _set_mod(f"narwhal3d.{real_name}", mod)
        spec.loader.exec_module(mod)

    _set_mod("narwhal3d.native_array_linear", native_array_linear)

    spec = importlib.util.spec_from_file_location("narwhal3d.commands", ROOT / "narwhal3d/commands.py")
    commands_mod = importlib.util.module_from_spec(spec)
    _set_mod("narwhal3d.commands", commands_mod)
    spec.loader.exec_module(commands_mod)
    return commands_mod, r3_stub


class _FakeFileObj:
    def __init__(self, name, geom, oid):
        self.Attributes = types.SimpleNamespace(Name=name, Id=oid)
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


class _FakeModel:
    def __init__(self, ctx):
        self._ctx = ctx
        self.file = types.SimpleNamespace(Objects=ctx._objects, Groups=[])
        self._object_registry = types.SimpleNamespace(observer=_FakeObserver())

    def object_id_by_name(self, name):
        return self._ctx._ids.get(name)

    def snapshot(self):
        return {
            "geoms": {k: copy.deepcopy(v) for k, v in self._ctx._geoms.items()},
            "ids": dict(self._ctx._ids),
            "selected": list(self._ctx._selected),
        }

    def restore(self, snap):
        self._ctx._geoms = {k: copy.deepcopy(v) for k, v in snap["geoms"].items()}
        self._ctx._ids = dict(snap["ids"])
        self._ctx._selected = list(snap["selected"])
        self._ctx._objects[:] = [
            _FakeFileObj(nm, self._ctx._geoms[nm], self._ctx._ids[nm])
            for nm in self._ctx._geoms
        ]


class _FakeCtx:
    def __init__(self, plane, undo_stack):
        self._plane = plane
        self.undo = undo_stack
        self._geoms = {}
        self._ids = {}
        self._objects = _FakeObjects()
        self._selected = []
        self._next_id = 1
        self.added = []
        self.model = _FakeModel(self)

    def active_cplane(self):
        return self._plane

    def add(self, geom, name, select=False):
        oid = self._next_id
        self._next_id += 1
        self._geoms[name] = geom
        self._ids[name] = oid
        self._objects.append(_FakeFileObj(name, geom, oid))
        if select:
            self._selected.append(name)
        return name

    def add_geometry(self, geom, base_name="Object", layer=None, attributes=None):
        self.note_change(base_name)
        nm = f"{base_name}_{self._next_id}"
        self.add(geom, nm, select=False)
        self.added.append(geom)
        return self._ids[nm], nm

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, name=None):
        if self.undo.recording and self.undo.captured:
            return False
        implicit = not self.undo.recording
        if implicit:
            self.undo.begin(name or "Change")
        captured = self.undo.capture(self.model.snapshot())
        if implicit:
            self.undo.end()
        return captured

    def selected_objects(self):
        return [types.SimpleNamespace(name=nm) for nm in self._selected]

    def geom_by_name(self, name):
        return self._geoms.get(name)


def _drive(cmd_cls, lines, ctx):
    cmd = cmd_cls()
    msg = cmd.begin(ctx)
    done = False
    for line in lines:
        msg, done = cmd.feed(line, ctx)
        if done:
            break
    return cmd, msg, done


class TestArrayLinearSpacingNativeAndCmd(unittest.TestCase):
    def setUp(self):
        native_array_linear._reset_for_tests()
        self.commands, self.r3 = _load_commands_module(self)
        self.cplane = sys.modules["narwhal3d.cplane"]
        self.undo = sys.modules["narwhal3d.undo"]
        self.commands.ArrayLinearCmd._last_counts[:] = [2, 1, 1]

    def tearDown(self):
        self.commands.ArrayLinearCmd._last_counts[:] = [2, 1, 1]
        native_array_linear._reset_for_tests()

    def test_01_native_offsets_3x2x1_x5_y7_exact(self):
        before = native_array_linear._native_calls
        offsets = native_array_linear.linear_offsets(
            3, 2, 1, 5.0, 7.0, 0.0,
            (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0),
        )
        self.assertGreater(native_array_linear._native_calls, before)
        expected = [
            (5.0, 0.0, 0.0),
            (10.0, 0.0, 0.0),
            (0.0, 7.0, 0.0),
            (5.0, 7.0, 0.0),
            (10.0, 7.0, 0.0),
        ]
        self.assertEqual(len(offsets), len(expected))
        for got, want in zip(offsets, expected):
            for c in range(3):
                self.assertLess(abs(got[c] - want[c]), 1e-12)

    def test_02_cmd_3x2x1_typed_x5_y7_and_single_undo(self):
        stack = self.undo.UndoStack()
        ctx = _FakeCtx(self.cplane.WORLD_TOP, stack)
        ctx.add(self.r3.Point(self.r3.Point3d(0.0, 0.0, 0.0)), "P0", select=True)

        cmd, msg, done = _drive(
            self.commands.ArrayLinearCmd, ["3", "2", "1", "5", "7", ""], ctx
        )

        self.assertTrue(done, msg)
        self.assertEqual(len(ctx.added), 5)
        coords = sorted(
            (round(g.Location.X, 12), round(g.Location.Y, 12), round(g.Location.Z, 12))
            for g in ctx.added
        )
        expected = [
            (0.0, 7.0, 0.0),
            (5.0, 0.0, 0.0),
            (5.0, 7.0, 0.0),
            (10.0, 0.0, 0.0),
            (10.0, 7.0, 0.0),
        ]
        self.assertEqual(coords, expected)
        self.assertEqual(len(ctx._geoms), 6)

        # Single Undo removes all 5 created copies
        rec = stack.undo(ctx.model.snapshot(), restore=ctx.model.restore)
        self.assertIsNotNone(rec)
        self.assertEqual(list(ctx._geoms.keys()), ["P0"])

    def test_03_enter_defaults_y_uses_x_and_z_uses_width_or_y(self):
        # Enter at Y uses X (width)
        ctx = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd = self.commands.ArrayLinearCmd()
        cmd.begin(ctx)
        for line in ("3", "2", "1", "5"):
            cmd.feed(line, ctx)
        self.assertIn("<5>", cmd.prompt)
        cmd.feed("", ctx)  # Enter at Y -> 5
        msg, done = cmd.feed("", ctx)  # Enter to accept
        self.assertTrue(done, msg)
        coords = sorted((round(g.Location.X, 12), round(g.Location.Y, 12)) for g in ctx.added)
        self.assertEqual(coords, [(0.0, 5.0), (5.0, 0.0), (5.0, 5.0), (10.0, 0.0), (10.0, 5.0)])

        # Enter at Z uses X (width distance) when nx > 1
        ctx2 = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx2.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd2 = self.commands.ArrayLinearCmd()
        cmd2.begin(ctx2)
        for line in ("2", "2", "2", "5", "7"):
            cmd2.feed(line, ctx2)
        self.assertIn("<5>", cmd2.prompt)
        cmd2.feed("", ctx2)  # Enter at Z -> 5 (width distance)
        msg2, done2 = cmd2.feed("", ctx2)
        self.assertTrue(done2, msg2)
        zs = sorted({round(g.Location.Z, 12) for g in ctx2.added})
        self.assertEqual(zs, [0.0, 5.0])

        # OURS: Enter at Z uses Y when nx == 1 and ny > 1
        ctx3 = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx3.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd3, msg3, done3 = _drive(
            self.commands.ArrayLinearCmd, ["1", "2", "2", "7", "", ""], ctx3
        )
        self.assertTrue(done3, msg3)
        coords3 = sorted((round(g.Location.Y, 12), round(g.Location.Z, 12)) for g in ctx3.added)
        self.assertEqual(coords3, [(0.0, 7.0), (7.0, 0.0), (7.0, 7.0)])

        # 1x1x2: no prior width/depth -> no <default> in prompt, empty Enter cancels
        ctx4 = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx4.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd4 = self.commands.ArrayLinearCmd()
        cmd4.begin(ctx4)
        for line in ("1", "1", "2"):
            cmd4.feed(line, ctx4)
        self.assertNotIn("<", cmd4.prompt)
        _m, done4 = cmd4.feed("", ctx4)
        self.assertTrue(done4)
        self.assertEqual(ctx4.added, [])

    def test_04_zero_refused_and_negative_allowed(self):
        ctx = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd = self.commands.ArrayLinearCmd()
        cmd.begin(ctx)
        for line in ("2", "2", "2"):
            cmd.feed(line, ctx)

        # Refuse 0 at Unit cell / X prompt
        idx = cmd.step_index
        msg, done = cmd.feed("0", ctx)
        self.assertFalse(done)
        self.assertIn("non-zero", msg)
        self.assertEqual(cmd.step_index, idx)

        # Accept negative X = -5
        cmd.feed("-5", ctx)
        # Refuse 0 at Y prompt
        idx_y = cmd.step_index
        msg_y, done_y = cmd.feed("0", ctx)
        self.assertFalse(done_y)
        self.assertIn("non-zero", msg_y)
        self.assertEqual(cmd.step_index, idx_y)

        # Accept negative Y = -7, refuse 0 at Z, accept negative Z = -3
        cmd.feed("-7", ctx)
        idx_z = cmd.step_index
        msg_z, done_z = cmd.feed("0", ctx)
        self.assertFalse(done_z)
        self.assertIn("non-zero", msg_z)
        self.assertEqual(cmd.step_index, idx_z)

        cmd.feed("-3", ctx)
        msg_ok, done_ok = cmd.feed("", ctx)
        self.assertTrue(done_ok, msg_ok)
        coords = sorted(
            (round(g.Location.X, 12), round(g.Location.Y, 12), round(g.Location.Z, 12))
            for g in ctx.added
        )
        self.assertIn((-5.0, -7.0, -3.0), coords)
        self.assertEqual(len(coords), 7)

    def test_05_picked_corners_and_front_cplane_preserved(self):
        # Picked corners (positive & negative) still work identically
        ctx = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd, msg, done = _drive(
            self.commands.ArrayLinearCmd, ["3", "2", "1", "2,0,0", "4,2.5,0", ""], ctx
        )
        self.assertTrue(done, msg)
        coords = sorted((round(g.Location.X, 12), round(g.Location.Y, 12)) for g in ctx.added)
        self.assertEqual(
            coords, [(0.0, 2.5), (2.0, 0.0), (2.0, 2.5), (4.0, 0.0), (4.0, 2.5)]
        )

        # FRONT CPlane: X=(1,0,0), Y=(0,0,1), Z=(0,-1,0)
        ctx_f = _FakeCtx(self.cplane.WORLD_FRONT, self.undo.UndoStack())
        ctx_f.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        _, msg_f, done_f = _drive(
            self.commands.ArrayLinearCmd, ["3", "2", "2", "2", "3", "4", ""], ctx_f
        )
        self.assertTrue(done_f, msg_f)
        coords_f = {
            (round(g.Location.X, 12), round(g.Location.Y, 12), round(g.Location.Z, 12))
            for g in ctx_f.added
        }
        self.assertIn((4.0, 0.0, 3.0), coords_f)
        self.assertIn((0.0, -4.0, 0.0), coords_f)
        self.assertIn((4.0, -4.0, 3.0), coords_f)

    def test_06_missing_or_empty_native_library_fails_closed(self):
        native_array_linear._reset_for_tests()
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            with self.assertRaises(native_array_linear.NativeArrayLinearError):
                native_array_linear.validate_spacing(5.0)
        native_array_linear._reset_for_tests()
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "/nonexistent/libnarwhal_pure_core.dll"}):
            with self.assertRaises(native_array_linear.NativeArrayLinearError):
                native_array_linear.validate_spacing(5.0)

    def test_07_other_corner_typed_length_and_boundary(self):
        # 1) Picked first corner -> typed positive length 5 + Enter at Y (uses width 5)
        ctx = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd = self.commands.ArrayLinearCmd()
        cmd.begin(ctx)
        for line in ("3", "2", "1", "2,0,0", "5"):
            msg, done = cmd.feed(line, ctx)
            self.assertFalse(done, msg)
        self.assertIsNone(cmd._cell_corner)
        self.assertIn("Y spacing or first reference point <5>", cmd.prompt)
        cmd.feed("", ctx)  # Enter -> y=5
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done, msg)
        coords = sorted((round(g.Location.X, 12), round(g.Location.Y, 12)) for g in ctx.added)
        self.assertEqual(coords, [(0.0, 5.0), (5.0, 0.0), (5.0, 5.0), (10.0, 0.0), (10.0, 5.0)])

        # 2) Picked first corner -> typed positive length 5 + typed Y 7
        ctx2 = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx2.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        _, msg2, done2 = _drive(
            self.commands.ArrayLinearCmd, ["3", "2", "1", "2,0,0", "5", "7", ""], ctx2
        )
        self.assertTrue(done2, msg2)
        coords2 = sorted((round(g.Location.X, 12), round(g.Location.Y, 12)) for g in ctx2.added)
        self.assertEqual(coords2, [(0.0, 7.0), (5.0, 0.0), (5.0, 7.0), (10.0, 0.0), (10.0, 7.0)])

        # 3) Picked first corner -> typed negative length -4 + typed Y -6
        ctx3 = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx3.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        _, msg3, done3 = _drive(
            self.commands.ArrayLinearCmd, ["2", "2", "1", "0,0,0", "-4", "-6", ""], ctx3
        )
        self.assertTrue(done3, msg3)
        coords3 = sorted((round(g.Location.X, 12), round(g.Location.Y, 12)) for g in ctx3.added)
        self.assertEqual(coords3, [(-4.0, -6.0), (-4.0, 0.0), (0.0, -6.0)])

        # 4) Picked first corner -> typed 0 refused without advancing; exact 1e-12 corner refused
        ctx4 = _FakeCtx(self.cplane.WORLD_TOP, self.undo.UndoStack())
        ctx4.add(self.r3.Point(self.r3.Point3d(0, 0, 0)), "P0", select=True)
        cmd4 = self.commands.ArrayLinearCmd()
        cmd4.begin(ctx4)
        for line in ("2", "2", "1", "0,0,0"):
            cmd4.feed(line, ctx4)
        idx = cmd4.step_index
        msg_zero, done_zero = cmd4.feed("0", ctx4)
        self.assertFalse(done_zero)
        self.assertIn("non-zero", msg_zero)
        self.assertEqual(cmd4.step_index, idx)
        msg_tiny, done_tiny = cmd4.feed("1e-12,2,0", ctx4)
        self.assertFalse(done_tiny)
        self.assertIn("width and a depth", msg_tiny)
        self.assertEqual(cmd4.step_index, idx)

    def test_08_array_preview_native_ctypes_route_and_no_doc_mutation(self):
        native_preview = _load_real("native_preview", "narwhal3d/native_preview.py")
        preview_mod = _load_real("preview", "narwhal3d/preview.py")

        # Direct literal control through the real ctypes route
        before_calls = native_preview._native_calls
        literal = native_preview.array_repeated_wires(
            [[(1.0, 2.0, 3.0), (4.0, 5.0, 6.0)]],
            [(0.0, 0.0, 0.0), (10.0, -2.0, 1.0)],
        )
        self.assertGreater(native_preview._native_calls, before_calls)
        self.assertEqual(
            literal,
            [
                [(1.0, 2.0, 3.0), (4.0, 5.0, 6.0)],
                [(11.0, 0.0, 4.0), (14.0, 3.0, 7.0)],
            ],
        )

        # Production preview.segments("array", ...) integration:
        # unchanged model count, exact master token, and Undo depth during motion/cancel
        stack = self.undo.UndoStack()
        ctx = _FakeCtx(self.cplane.WORLD_TOP, stack)
        pt = self.r3.Point(self.r3.Point3d(1.0, 2.0, 3.0))
        pt._representation = "exact-master-token"
        ctx.add(pt, "P0", select=True)

        cmd = self.commands.ArrayLinearCmd()
        cmd.begin(ctx)
        # Non-accept / no-cell stage gives no rows
        self.assertEqual(
            preview_mod.segments("array", [["P0"]], (5.0, 5.0, 0.0), self.cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd),
            [],
        )
        for line in ("3", "2", "1", "5", "7"):
            msg, done = cmd.feed(line, ctx)
            self.assertFalse(done, msg)
        calls_before_motion = native_preview._native_calls
        with patch.object(
            sys.modules["narwhal3d.bridge"], "extract_wireframe", lambda _g: ([], []), create=True
        ):
            rows = preview_mod.segments(
                "array", [["P0"]], (8.0, 9.0, 0.0), self.cplane.WORLD_TOP,
                resolve=ctx.geom_by_name, cmd=cmd,
            )
        self.assertGreater(native_preview._native_calls, calls_before_motion)
        self.assertEqual(len(rows), 5)
        self.assertEqual(rows[0], [(6.0, 2.0, 3.0), (6.0, 2.0, 3.0)])
        self.assertEqual(rows[4], [(11.0, 9.0, 3.0), (11.0, 9.0, 3.0)])
        # Motion and cancel must cause zero document/Undo/master changes
        self.assertEqual(len(ctx._geoms), 1)
        self.assertEqual(ctx._geoms["P0"]._representation, "exact-master-token")
        self.assertEqual(len(stack.undo_names()), 0)

        # Missing native library fails closed on the direct wrapper
        with patch.object(native_preview, "_array_cache", None), \
                patch.dict(os.environ, {"NARWHAL_PURE_CORE": "/nonexistent/narwhal_pure_core.dll"}):
            with self.assertRaises(native_preview.NativePreviewError):
                native_preview.array_repeated_wires([[(1.0, 2.0, 3.0)]], [(0.0, 0.0, 0.0)])

        # Production preview.segments dispatcher: preserves command safety (returns [])
        # while surfacing a named diagnostic/refusal and logging a warning on
        # NativePreviewError (missing library or malformed native reply), and resets on
        # ordinary empty stages.
        seen_warnings = []

        class _SeenHandler(logging.Handler):
            def emit(self, record):
                seen_warnings.append(record.getMessage())

        logger = logging.getLogger("narwhal3d.preview")
        handler = _SeenHandler()
        logger.addHandler(handler)
        try:
            with patch.object(
                sys.modules["narwhal3d.bridge"], "extract_wireframe", lambda _g: ([], []), create=True
            ):
                # 1. Missing/stale native library for array_repeated_wires through preview.segments
                with patch.object(native_preview, "_array_cache", None), \
                        patch.object(native_preview.C, "CDLL", side_effect=OSError("missing test dll")):
                    out = preview_mod.segments(
                        "array", [["P0"]], (8.0, 9.0, 0.0), self.cplane.WORLD_TOP,
                        resolve=ctx.geom_by_name, cmd=cmd,
                    )
                self.assertEqual(out, [])
                refusal = preview_mod.last_preview_refusal()
                self.assertIsNotNone(refusal)
                self.assertIn("array", refusal)
                self.assertIn("NativePreviewError", refusal)
                self.assertIn("missing or stale", refusal)
                self.assertTrue(any("NativePreviewError" in m for m in seen_warnings))

                # 2. Malformed native reply through preview.segments
                seen_warnings.clear()

                def _bad_reply(*_args):
                    return 99

                cur_key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
                with patch.object(native_preview, "_array_cache", (cur_key, _bad_reply)):
                    out_bad = preview_mod.segments(
                        "array", [["P0"]], (8.0, 9.0, 0.0), self.cplane.WORLD_TOP,
                        resolve=ctx.geom_by_name, cmd=cmd,
                    )
                self.assertEqual(out_bad, [])
                refusal_bad = preview_mod.last_preview_refusal()
                self.assertIsNotNone(refusal_bad)
                self.assertIn("array", refusal_bad)
                self.assertIn("NativePreviewError", refusal_bad)
                self.assertIn("protocol status 99", refusal_bad)
                self.assertTrue(any("protocol status 99" in m for m in seen_warnings))

                # 3. Ordinary empty stage resets last_preview_refusal() to None
                cmd_none = self.commands.ArrayLinearCmd()
                cmd_none.begin(ctx)
                self.assertEqual(
                    preview_mod.segments(
                        "array", [["P0"]], (5.0, 5.0, 0.0), self.cplane.WORLD_TOP,
                        resolve=ctx.geom_by_name, cmd=cmd_none,
                    ),
                    [],
                )
                self.assertIsNone(preview_mod.last_preview_refusal())

                # 4. Subsequent valid accept stage succeeds with no refusal
                rows_after = preview_mod.segments(
                    "array", [["P0"]], (8.0, 9.0, 0.0), self.cplane.WORLD_TOP,
                    resolve=ctx.geom_by_name, cmd=cmd,
                )
                self.assertEqual(len(rows_after), 5)
                self.assertIsNone(preview_mod.last_preview_refusal())
        finally:
            logger.removeHandler(handler)


if __name__ == "__main__":
    unittest.main()
