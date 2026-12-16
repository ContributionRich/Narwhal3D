"""Parity, C ABI boundary, refusal, command-wiring, and real-OCCT tests for
Rust-backed ``OffsetSrf ThroughPoint`` and ``Shell EditThickness`` (#54, #402).

Standalone tests exercise ``narwhal3d.native_offset_shell`` and the C ABI
exports ``narwhal_pure_core_through_point_distance_v1``,
``narwhal_pure_core_validate_shell_thickness_v1``, and
``narwhal_pure_core_validate_shell_edit_v1`` directly against the compiled
``narwhal_pure_core`` shared library (DLL/SO).

Command-wiring tests import ``narwhal3d.commands``, ``narwhal3d.bridge``,
``narwhal3d.model``, and ``narwhal3d.undo`` directly (no AST extraction or
``exec``) and verify ``ShellCmd`` (``EditThickness`` in-place replacement,
identity/attribute preservation, ``DeleteInput`` independence, single-step
Undo/Redo, normal ``Shell`` flow, and clean refusals) and ``OffsetSrfCmd``
(``ThroughPoint``).

Real-OCCT integration tests exercise the full ``bridge.make_box`` ->
``bridge.shell_occt`` -> ``ShellCmd EditThickness`` -> Undo/Redo ->
``.3dm`` save/reload pipeline with exact analytic volumes (424 -> 712)
whenever ``geometry-core`` and the native document observer are installed.
"""
from __future__ import annotations

import ctypes
import json
import math
import os
from pathlib import Path
import random
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_offset_shell  # noqa: E402

try:
    import rhino3dm as r3
    from narwhal3d import bridge as _bridge
    from narwhal3d import commands as _commands
    from narwhal3d import kernel as _kernel
    from narwhal3d import model as _model
    from narwhal3d import nearest as _nearest
    from narwhal3d import offset as _offset
    from narwhal3d import undo as _undo

    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _bridge = _commands = _kernel = _model = _nearest = _offset = _undo = None
    _HAVE_RHINO3DM = False


def _probe_real_occt_model():
    if not _HAVE_RHINO3DM:
        return False, "rhino3dm not installed"
    try:
        m = _model.NarwhalModel()
        del m
    except Exception as exc:  # noqa: BLE001
        return False, f"NarwhalModel unavailable ({exc})"
    try:
        box = _bridge.make_box((0, 0, 0), (2, 2, 0), 2)
        _bridge.shell_occt(box, [(1, 1, 2)], 0.25)
    except Exception as exc:  # noqa: BLE001
        return False, f"OCCT geometry-core shell replay unavailable ({exc})"
    return True, ""


_HAVE_REAL_OCCT_MODEL, _REAL_OCCT_SKIP_REASON = _probe_real_occt_model()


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
        fn_tp, fn_th, fn_se, fn_od, _fn_op = native_offset_shell._binding()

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

    def test_offset_srf_distances_direct_c_abi_sentinels(self):
        _, _, _, fn_od, _ = native_offset_shell._binding()
        # OffsetSrf distances: short buffer, null out_len, zero distance, and BothSides=+d/-d
        od_buf = (ctypes.c_double * 2)(-666.0, -666.0)
        od_len = ctypes.c_size_t(0xBEEF)
        self.assertEqual(fn_od(2.0, 1, 1e-6, od_buf, 1, ctypes.byref(od_len)), 1)
        self.assertEqual(od_len.value, 2)
        self.assertEqual(list(od_buf), [-666.0, -666.0])
        self.assertEqual(fn_od(2.0, 1, 1e-6, od_buf, 2, None), -1)
        self.assertEqual(fn_od(0.0, 1, 1e-6, od_buf, 2, ctypes.byref(od_len)), 2)
        self.assertEqual(list(od_buf), [-666.0, -666.0])
        self.assertEqual(fn_od(-2.0, 1, 1e-6, od_buf, 2, ctypes.byref(od_len)), 0)
        self.assertEqual(od_len.value, 2)
        self.assertEqual(list(od_buf), [2.0, -2.0])

    def test_offset_srf_distances_policy_and_refusals(self):
        self.assertEqual(native_offset_shell.offset_srf_distances(2.0, both_sides=False), (2.0,))
        self.assertEqual(native_offset_shell.offset_srf_distances(-2.0, both_sides=False), (-2.0,))
        self.assertEqual(native_offset_shell.offset_srf_distances(2.0, both_sides=True), (2.0, -2.0))
        self.assertEqual(native_offset_shell.offset_srf_distances(-2.0, both_sides=True), (2.0, -2.0))
        for bad in (0.0, 1e-9, float("nan"), float("inf"), True):
            with self.assertRaises(ValueError):
                native_offset_shell.offset_srf_distances(bad, both_sides=True, tolerance=1e-6)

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
            with self.assertRaises(native_offset_shell.NativeOffsetShellError):
                native_offset_shell.offset_srf_distances(2.0, both_sides=True)
        native_offset_shell._reset_for_tests()


def _make_recipe_brep(recipe=None):
    """Create a real rhino3dm Brep box optionally tagged with a JSON recipe."""
    box = r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(10, 10, 10)))
    brep = r3.Brep.CreateFromBox(box)
    if recipe is not None:
        brep.SetUserString("narwhal.recipe", json.dumps(recipe, sort_keys=True))
    return brep


def _make_planar_surface_brep(z=0.0):
    plane = r3.Plane(r3.Point3d(0, 0, z), r3.Vector3d(1, 0, 0), r3.Vector3d(0, 1, 0))
    ps = r3.PlaneSurface(plane, r3.Interval(0, 4), r3.Interval(0, 4))
    return r3.Brep.CreateFromSurface(ps)


class _File3dmModel:
    """Real ``r3.File3dm``-backed document harness that delegates
    ``replace_geometry`` directly to ``NarwhalModel.replace_geometry``.
    Used when the native document observer is absent (e.g. Windows host)."""

    def __init__(self):
        self.file = r3.File3dm()
        self.file.Settings.ModelAbsoluteTolerance = 1e-6
        default_layer = r3.Layer()
        default_layer.Name = "Default"
        self.file.Layers.Add(default_layer)
        self.before_change = None
        self.removed_ids = []

    def _will_change(self):
        if self.before_change is not None:
            self.before_change()

    def absolute_tolerance(self):
        return float(self.file.Settings.ModelAbsoluteTolerance)

    def add_layer(self, name, color=(255, 255, 255)):
        layer = r3.Layer()
        layer.Name = name
        layer.Color = (int(color[0]), int(color[1]), int(color[2]), 255)
        return self.file.Layers.Add(layer)

    def add_object(self, geom, name=None, layer_index=0, attributes=None):
        self._will_change()
        attr = r3.ObjectAttributes() if attributes is None else attributes
        if name:
            attr.Name = name
        attr.LayerIndex = int(layer_index)
        oid = self.file.Objects.Add(geom, attr)
        return str(oid), attr

    def object_id_by_name(self, name):
        low = name.lower()
        for fobj in self.file.Objects:
            if (fobj.Attributes.Name or "").lower() == low:
                return str(fobj.Attributes.Id)
        return None

    def remove_object(self, obj_id):
        key = str(obj_id)
        if self.file.Objects.FindId(key) is None:
            return False
        self._will_change()
        self.removed_ids.append(key)
        self.file.Objects.Delete(key)
        return True

    def replace_geometry(self, obj_id, geom):
        return _model.NarwhalModel.replace_geometry(self, obj_id, geom)

    def snapshot(self):
        return self.file.Encode()

    def restore(self, snap):
        self.file = r3.File3dm.Decode(snap)


class _DocCtx:
    """Headless command context backed by a real ``r3.File3dm`` and Rust ``UndoStack``."""

    def __init__(self):
        self.model = _File3dmModel()
        self.undo = _undo.UndoStack()
        self.selected = []
        self.added = []
        self.counters = {}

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
        record = self.undo.undo(self.model.snapshot(), restore=self.model.restore)
        return record.name if record is not None else None

    def redo_last(self):
        record = self.undo.redo(self.model.snapshot(), restore=self.model.restore)
        return record.name if record is not None else None

    def geom_by_name(self, name):
        low = name.lower()
        for fobj in self.model.file.Objects:
            if (fobj.Attributes.Name or "").lower() == low:
                return fobj.Geometry
        return None

    def fobj_by_name(self, name):
        low = name.lower()
        for fobj in self.model.file.Objects:
            if (fobj.Attributes.Name or "").lower() == low:
                return fobj
        return None

    def add_geometry(self, geom, base_name, layer_index=0, attributes=None):
        self.note_change()
        display = base_name
        idx = 1
        while self.geom_by_name(display) is not None:
            display = f"{base_name}.{idx:03d}"
            idx += 1
        oid, _ = self.model.add_object(geom, name=display, layer_index=layer_index, attributes=attributes)
        self.added.append((display, geom))
        return oid, display

    def selected_names(self):
        return list(self.selected)


def _drive_cmd(cmd_cls, inputs, ctx, select=()):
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


@unittest.skipUnless(_HAVE_RHINO3DM, "requires rhino3dm")
class CommandWiringTests(unittest.TestCase):
    """Exercises real ``narwhal3d.commands.ShellCmd``, ``OffsetSrfCmd``,
    ``bridge.edit_shell_thickness_occt``, ``NarwhalModel.replace_geometry``,
    and Rust ``UndoStack`` directly on the imported modules."""

    def setUp(self):
        native_offset_shell._reset_for_tests()
        _commands.OffsetSrfCmd._sticky_distance[0] = 1.0
        self.replayed_recipes = []
        self.occt_fail = {"msg": None, "airtight": True, "missing": False}
        self.offset_calls = []
        self.shell_calls = []

        fake_occt = types.SimpleNamespace(
            from_recipe=lambda rec: (
                (_ for _ in ()).throw(RuntimeError(self.occt_fail["msg"]))
                if self.occt_fail["msg"]
                else (self.replayed_recipes.append(dict(rec)) or {"shape": dict(rec)})
            ),
            is_airtight=lambda shape: self.occt_fail["airtight"],
        )

        def _fake_recipe_of(geom):
            raw = geom.GetUserString("narwhal.recipe") if geom is not None else ""
            return json.loads(raw) if raw else None

        fake_kernel = types.SimpleNamespace(
            recipe_of=_fake_recipe_of,
            master_of=lambda _geom: None,
        )

        def _fake_shell_occt(geom, remove_points, thickness, remove_faces=()):
            self.shell_calls.append((geom, list(remove_points), float(thickness), list(remove_faces)))
            base = _fake_recipe_of(geom) or {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0}
            rem = list(remove_faces) or [1]
            return _make_recipe_brep(
                {"kind": "shell", "a": base, "remove": rem, "thickness": float(thickness)}
            )

        def _fake_offset_surface_solid(geom, distance):
            self.offset_calls.append(("solid", geom, float(distance)))
            return _make_recipe_brep({"kind": "thick_surface", "distance": float(distance)})

        def _fake_surface_offset(ns, distance):
            self.offset_calls.append(("surface", ns, float(distance)))
            plane = r3.Plane(
                r3.Point3d(0, 0, float(distance)),
                r3.Vector3d(1, 0, 0),
                r3.Vector3d(0, 1, 0),
            )
            return types.SimpleNamespace(
                curve=r3.PlaneSurface(plane, r3.Interval(0, 4), r3.Interval(0, 4)),
                warning="",
            )

        patchers = [
            patch.object(_bridge, "_occt", side_effect=lambda: None if self.occt_fail["missing"] else fake_occt),
            patch.object(_bridge, "_kernel", return_value=fake_kernel),
            patch.object(_bridge, "occt_backed", side_effect=lambda _shape, rec: _make_recipe_brep(rec)),
            patch.object(_bridge, "shell_occt", side_effect=_fake_shell_occt),
            patch.object(_bridge, "offset_surface_solid", side_effect=_fake_offset_surface_solid),
            patch.object(_offset, "surface_offset", side_effect=_fake_surface_offset),
            # The fake kernel has no registry; exact registration of the Solid=No output
            # is proven against the real kernel by spike/test_offsetsrf_solidno_step.py.
            patch.object(_bridge, "register_exact_output", return_value=None),
        ]
        for p in patchers:
            p.start()
            self.addCleanup(p.stop)

    def _add_styled_shell(self, ctx, name, recipe, layer_name="Brackets", color=(220, 40, 20, 255)):
        layer_idx = ctx.model.add_layer(layer_name, color=(40, 120, 220))
        attrs = r3.ObjectAttributes()
        attrs.ObjectColor = color
        attrs.ColorSource = r3.ObjectColorSource.ColorFromObject
        attrs.SetUserString("part_no", "BRK-402")
        oid, _ = ctx.model.add_object(
            _make_recipe_brep(recipe), name=name, layer_index=layer_idx, attributes=attrs
        )
        return oid, layer_idx, color

    def test_shell_edit_thickness_preselected_replays_recipe_in_single_undo(self):
        ctx = _DocCtx()
        orig_recipe = {
            "kind": "shell",
            "a": {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0},
            "remove": [6, 2, 6],
            "thickness": 1.0,
            "xform": [1, 0, 0, 5, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
        }
        orig_id, layer_idx, color = self._add_styled_shell(ctx, "Bracket", orig_recipe)

        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "2.5"], ctx, select=["Bracket"])
        self.assertTrue(done, msg)
        self.assertIn("Updated Bracket", msg)
        self.assertIn("2.5", msg)

        # Single Undo step recorded for the execution
        self.assertEqual(ctx.undo.undo_names(), ["Shell"])
        # Durable recipe replayed with sorted deduplicated faces, updated thickness, preserved xform
        self.assertEqual(len(self.replayed_recipes), 1)
        replayed = self.replayed_recipes[0]
        self.assertEqual(replayed["kind"], "shell")
        self.assertEqual(replayed["remove"], [2, 6])
        self.assertEqual(replayed["thickness"], 2.5)
        self.assertEqual(replayed["xform"], orig_recipe["xform"])

        # In-place replacement: 1 object, no new add_geometry, Id + attributes preserved
        self.assertEqual(len(ctx.model.file.Objects), 1)
        self.assertEqual(ctx.added, [])
        fobj = ctx.fobj_by_name("Bracket")
        self.assertIsNotNone(fobj)
        self.assertEqual(str(fobj.Attributes.Id), orig_id)
        self.assertEqual(fobj.Attributes.Name, "Bracket")
        self.assertEqual(fobj.Attributes.LayerIndex, layer_idx)
        self.assertEqual(fobj.Attributes.ObjectColor, color)
        self.assertEqual(fobj.Attributes.ColorSource, r3.ObjectColorSource.ColorFromObject)
        self.assertEqual(fobj.Attributes.GetUserString("part_no"), "BRK-402")
        self.assertEqual(json.loads(fobj.Geometry.GetUserString("narwhal.recipe"))["thickness"], 2.5)

        # One Undo restores thickness 1.0 under the same Id and attributes; Redo restores 2.5
        self.assertEqual(ctx.undo_last(), "Shell")
        self.assertEqual(len(ctx.model.file.Objects), 1)
        undone = ctx.fobj_by_name("Bracket")
        self.assertEqual(str(undone.Attributes.Id), orig_id)
        self.assertEqual(undone.Attributes.LayerIndex, layer_idx)
        self.assertEqual(undone.Attributes.ObjectColor, color)
        self.assertEqual(json.loads(undone.Geometry.GetUserString("narwhal.recipe"))["thickness"], 1.0)

        self.assertEqual(ctx.redo_last(), "Shell")
        redone = ctx.fobj_by_name("Bracket")
        self.assertEqual(str(redone.Attributes.Id), orig_id)
        self.assertEqual(redone.Attributes.LayerIndex, layer_idx)
        self.assertEqual(redone.Attributes.ObjectColor, color)
        self.assertEqual(json.loads(redone.Geometry.GetUserString("narwhal.recipe"))["thickness"], 2.5)

    def test_shell_edit_thickness_before_selection_and_delete_input_no(self):
        # Issue #402 (OURS): EditThickness always edits the shelled object in place
        # regardless of DeleteInput (which governs shell creation only).
        ctx = _DocCtx()
        orig_recipe = {
            "kind": "shell",
            "a": {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0},
            "remove": [1],
            "thickness": 1.0,
        }
        orig_id, layer_idx, color = self._add_styled_shell(ctx, "MyShell", orig_recipe)

        _, msg, done = _drive_cmd(
            _commands.ShellCmd, ["DeleteInput=No", "EditThickness", "MyShell", "0.5"], ctx
        )
        self.assertTrue(done, msg)
        self.assertIn("Updated MyShell", msg)
        self.assertEqual(self.replayed_recipes[-1]["thickness"], 0.5)
        # In-place replacement: still exactly 1 object (no duplicate), same Id and attributes
        self.assertEqual(len(ctx.model.file.Objects), 1)
        self.assertEqual(ctx.added, [])
        fobj = ctx.fobj_by_name("MyShell")
        self.assertIsNotNone(fobj)
        self.assertEqual(str(fobj.Attributes.Id), orig_id)
        self.assertEqual(fobj.Attributes.Name, "MyShell")
        self.assertEqual(fobj.Attributes.LayerIndex, layer_idx)
        self.assertEqual(fobj.Attributes.ObjectColor, color)
        self.assertEqual(json.loads(fobj.Geometry.GetUserString("narwhal.recipe"))["thickness"], 0.5)

    def test_shell_edit_thickness_enter_uses_thickness_option_and_ignores_pick_face(self):
        ctx = _DocCtx()
        orig_recipe = {
            "kind": "shell",
            "a": {"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0},
            "remove": [3],
            "thickness": 1.0,
        }
        orig_id, _, _ = self._add_styled_shell(ctx, "Shell", orig_recipe)

        cmd, msg, done = _drive_cmd(
            _commands.ShellCmd, ["Thickness=1.75", "EditThickness"], ctx, select=["Shell"]
        )
        self.assertFalse(done)
        self.assertIsNone(cmd.pick_face("Shell", 2, (0, 0, 0), ctx))
        self.assertEqual(cmd._faces, [])
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done, msg)
        self.assertEqual(self.replayed_recipes[-1]["thickness"], 1.75)
        self.assertEqual(self.replayed_recipes[-1]["remove"], [3])
        self.assertEqual(len(ctx.model.file.Objects), 1)
        self.assertEqual(str(ctx.fobj_by_name("Shell").Attributes.Id), orig_id)

    def test_shell_edit_thickness_refuses_non_shelled_and_invalid_thickness_without_mutation(self):
        ctx = _DocCtx()
        ctx.model.add_object(_make_recipe_brep({"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0}), name="PlainBox")
        ctx.model.add_object(_make_recipe_brep(None), name="NoRecipe")
        shell_id, _, _ = self._add_styled_shell(
            ctx,
            "Shell",
            {"kind": "shell", "a": {"kind": "box"}, "remove": [1], "thickness": 1.0},
        )
        initial_count = len(ctx.model.file.Objects)

        # Non-shelled solid refused cleanly
        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "0.5"], ctx, select=["PlainBox"])
        self.assertTrue(done)
        self.assertIn("not created by Shell", msg)
        self.assertEqual(len(ctx.model.file.Objects), initial_count)
        self.assertEqual(ctx.undo.undo_names(), [])

        # Recipe-less object refused cleanly
        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "0.5"], ctx, select=["NoRecipe"])
        self.assertTrue(done)
        self.assertIn("not created by Shell", msg)
        self.assertEqual(len(ctx.model.file.Objects), initial_count)
        self.assertEqual(ctx.undo.undo_names(), [])

        # Non-positive thickness refused cleanly
        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "-1"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("positive", msg)
        self.assertEqual(len(ctx.model.file.Objects), initial_count)
        self.assertEqual(ctx.undo.undo_names(), [])

        # Option Thickness=-2 refused immediately via Rust validation
        cmd, msg, done = _drive_cmd(_commands.ShellCmd, ["Thickness=-2"], ctx, select=["Shell"])
        self.assertFalse(done)
        self.assertIn("positive", msg)
        self.assertEqual(cmd.opt["Thickness"], 1.0)

        # Kernel failure (wall too thick) leaves input untouched
        self.occt_fail["msg"] = "a 50 wall is too thick"
        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "50"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("too thick", msg)
        self.assertEqual(str(ctx.fobj_by_name("Shell").Attributes.Id), shell_id)
        self.assertEqual(len(ctx.model.file.Objects), initial_count)
        self.assertEqual(ctx.undo.undo_names(), [])
        self.occt_fail["msg"] = None

        # Non-airtight replay result refused by name without document mutation
        self.occt_fail["airtight"] = False
        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "0.5"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("not a closed solid", msg)
        self.assertEqual(str(ctx.fobj_by_name("Shell").Attributes.Id), shell_id)
        self.assertEqual(len(ctx.model.file.Objects), initial_count)
        self.assertEqual(ctx.undo.undo_names(), [])
        self.occt_fail["airtight"] = True

        # Missing OCCT kernel refused by name without document mutation
        self.occt_fail["missing"] = True
        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "0.5"], ctx, select=["Shell"])
        self.assertTrue(done)
        self.assertIn("OCCT kernel", msg)
        self.assertEqual(str(ctx.fobj_by_name("Shell").Attributes.Id), shell_id)
        self.assertEqual(len(ctx.model.file.Objects), initial_count)
        self.assertEqual(ctx.undo.undo_names(), [])
        self.occt_fail["missing"] = False

    def test_normal_shell_flow_preserved(self):
        ctx = _DocCtx()
        ctx.model.add_object(_make_recipe_brep({"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 3.0}), name="B")
        cmd, _, done = _drive_cmd(_commands.ShellCmd, [], ctx, select=["B"])
        self.assertFalse(done)
        ans = cmd.pick_face("B", 2, (2, 2, 3), ctx)
        self.assertEqual(ans, ("1 face(s) picked -- press Enter when done", False))
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done, msg)
        self.assertIn("Created", msg)
        self.assertEqual(len(self.shell_calls), 1)
        self.assertEqual(self.shell_calls[0][3], [2])

    def test_offsetsrf_through_point_uses_rust_preserves_sticky_and_refuses_zero(self):
        ctx = _DocCtx()
        ctx.model.add_object(_make_planar_surface_brep(z=0.0), name="S")
        _commands.OffsetSrfCmd._sticky_distance[0] = 2.0

        # Off-edge point (9, 9, -1.5) -> signed normal projection is -1.5, sticky Distance stays 2.0
        _, msg, done = _drive_cmd(
            _commands.OffsetSrfCmd, ["ThroughPoint", "9,9,-1.5"], ctx, select=["S"]
        )
        self.assertTrue(done, msg)
        self.assertEqual(self.offset_calls[-1][0], "solid")
        self.assertAlmostEqual(self.offset_calls[-1][2], -1.5, places=12)
        self.assertEqual(_commands.OffsetSrfCmd._sticky_distance[0], 2.0)
        self.assertEqual(ctx.undo.undo_names(), ["OffsetSrf"])
        self.assertEqual(len(ctx.model.removed_ids), 1)

        # Solid=No path through point
        ctx2 = _DocCtx()
        ctx2.model.add_object(_make_planar_surface_brep(z=0.0), name="S2")
        _, msg, done = _drive_cmd(
            _commands.OffsetSrfCmd, ["Solid=No", "ThroughPoint", "2,2,2.5"], ctx2, select=["S2"]
        )
        self.assertTrue(done, msg)
        self.assertEqual(self.offset_calls[-1][0], "surface")
        self.assertAlmostEqual(self.offset_calls[-1][2], 2.5, places=12)
        self.assertEqual(_commands.OffsetSrfCmd._sticky_distance[0], 2.0)

        # Point on surface refused by name with zero document change
        ctx3 = _DocCtx()
        ctx3.model.add_object(_make_planar_surface_brep(z=0.0), name="S3")
        _, msg, done = _drive_cmd(
            _commands.OffsetSrfCmd, ["ThroughPoint", "2,2,0"], ctx3, select=["S3"]
        )
        self.assertTrue(done)
        self.assertIn("lies on the surface", msg)
        self.assertIsNotNone(ctx3.geom_by_name("S3"))
        self.assertEqual(ctx3.added, [])

        # Choosing ThroughPoint before selecting a surface is refused without activating the mode
        cmd0, msg0, done0 = _drive_cmd(_commands.OffsetSrfCmd, ["ThroughPoint"], ctx3)
        self.assertFalse(done0)
        self.assertIn("first", msg0)
        self.assertEqual(cmd0.active_modes(), set())

    def _patch_both_sides(self, solid_neg_fail=None, surface_neg_fail=None, boolean_decline=None):
        """BothSides fakes on top of setUp's: a failing inside (negative) offset and an
        exact-union decline, recorded like the other bridge calls."""
        self.boolean_calls = []

        def _solid(geom, distance):
            self.offset_calls.append(("solid", geom, float(distance)))
            if float(distance) < 0.0 and solid_neg_fail:
                raise ValueError(solid_neg_fail)
            return _make_recipe_brep({"kind": "thick_surface", "distance": float(distance)})

        def _surface(ns, distance):
            self.offset_calls.append(("surface", ns, float(distance)))
            if float(distance) < 0.0 and surface_neg_fail:
                return types.SimpleNamespace(curve=None, warning=surface_neg_fail)
            plane = r3.Plane(
                r3.Point3d(0, 0, float(distance)), r3.Vector3d(1, 0, 0), r3.Vector3d(0, 1, 0)
            )
            return types.SimpleNamespace(
                curve=r3.PlaneSurface(plane, r3.Interval(0, 4), r3.Interval(0, 4)), warning=""
            )

        def _boolean(geom_a, geom_b, operation):
            self.boolean_calls.append((operation, geom_a, geom_b))
            # the real boolean_occt accepts only these names (bridge.boolean_occt)
            if operation not in ("UNION", "DIFFERENCE", "INTERSECT"):
                raise ValueError(f"unknown boolean operation {operation!r}")
            if boolean_decline:
                return None
            return _make_recipe_brep({"kind": "boolean", "op": operation})

        for p in (
            patch.object(_bridge, "offset_surface_solid", side_effect=_solid),
            patch.object(_offset, "surface_offset", side_effect=_surface),
            patch.object(_bridge, "boolean_occt", side_effect=_boolean),
            patch.object(_bridge, "last_occt_decline", return_value=boolean_decline, create=True),
        ):
            p.start()
            self.addCleanup(p.stop)

    @staticmethod
    def _z(geom):
        return geom.GetBoundingBox().Min.Z

    def test_offsetsrf_both_sides_surface_and_solid_slab_single_undo(self):
        self._patch_both_sides()
        # Solid=No, BothSides=Yes, Distance=2 on plane at z=0 -> two planes at z=+2 and z=-2
        ctx = _DocCtx()
        ctx.model.add_object(_make_planar_surface_brep(z=0.0), name="P")
        _, msg, done = _drive_cmd(
            _commands.OffsetSrfCmd, ["Solid=No", "BothSides=Yes", "Distance=2", ""], ctx, select=["P"]
        )
        self.assertTrue(done, msg)
        self.assertEqual([round(self._z(g), 9) for _, g in ctx.added], [2.0, -2.0])
        self.assertEqual(ctx.undo.undo_names(), ["OffsetSrf"])
        self.assertIsNone(ctx.geom_by_name("P"))

        # Solid=Yes, BothSides=Yes, Distance=2 -> +2 and -2 solids united into one solid
        ctx2 = _DocCtx()
        ctx2.model.add_object(_make_planar_surface_brep(z=0.0), name="P2")
        self.offset_calls.clear()
        self.boolean_calls.clear()
        _, msg2, done2 = _drive_cmd(
            _commands.OffsetSrfCmd, ["Solid=Yes", "BothSides=Yes", "Distance=2", ""], ctx2, select=["P2"]
        )
        self.assertTrue(done2, msg2)
        self.assertEqual(
            [(kind, dist) for kind, _, dist in self.offset_calls], [("solid", 2.0), ("solid", -2.0)]
        )
        self.assertEqual([call[0] for call in self.boolean_calls], ["UNION"])
        self.assertEqual(len(ctx2.added), 1)
        self.assertEqual(ctx2.undo.undo_names(), ["OffsetSrf"])
        self.assertIsNone(ctx2.geom_by_name("P2"))

        # DeleteInput=No preserves input; FlipAll with BothSides still offsets +d and -d
        ctx3 = _DocCtx()
        ctx3.model.add_object(_make_planar_surface_brep(z=0.0), name="P3")
        _, msg3, done3 = _drive_cmd(
            _commands.OffsetSrfCmd,
            ["Solid=No", "DeleteInput=No", "BothSides=Yes", "FlipAll", "Distance=3", ""],
            ctx3,
            select=["P3"],
        )
        self.assertTrue(done3, msg3)
        self.assertIsNotNone(ctx3.geom_by_name("P3"))
        self.assertEqual([round(self._z(g), 9) for _, g in ctx3.added], [3.0, -3.0])
        self.assertEqual(ctx3.undo.undo_names(), ["OffsetSrf"])

        # Unimplemented options keep refusing by name
        for bad_opt in ("Corner=Round", "Loose=Yes", "Tolerance=0.01"):
            ctx4 = _DocCtx()
            ctx4.model.add_object(_make_planar_surface_brep(z=0.0), name="P4")
            _, bad_msg, bad_done = _drive_cmd(_commands.OffsetSrfCmd, [bad_opt], ctx4, select=["P4"])
            self.assertFalse(bad_done)
            self.assertIn("not implemented yet", bad_msg)

        # BothSides on a polysurface is refused by name with no document change
        ctx5 = _DocCtx()
        ctx5.model.add_object(_make_recipe_brep({"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}), name="B5")
        _, msg5, done5 = _drive_cmd(
            _commands.OffsetSrfCmd, ["BothSides=Yes", "Distance=1", ""], ctx5, select=["B5"]
        )
        self.assertTrue(done5)
        self.assertIn("BothSides on POLYSURFACES is not implemented yet", msg5)
        self.assertEqual(ctx5.added, [])
        self.assertIsNotNone(ctx5.geom_by_name("B5"))

    def test_offsetsrf_both_sides_inside_refusal_and_boolean_decline_leave_doc_unchanged(self):
        # Solid=No: inside offset fails (d > curvature radius) -> refused by name, nothing added
        self._patch_both_sides(
            surface_neg_fail="offset inverts the surface (|distance| exceeds the radius of curvature); refused"
        )
        ctx = _DocCtx()
        ctx.model.add_object(_make_planar_surface_brep(z=0.0), name="C")
        _, msg, done = _drive_cmd(
            _commands.OffsetSrfCmd, ["Solid=No", "BothSides=Yes", "Distance=6", ""], ctx, select=["C"]
        )
        self.assertTrue(done)
        self.assertIn("radius of curvature", msg)
        self.assertEqual(ctx.added, [])
        self.assertIsNotNone(ctx.geom_by_name("C"))

    def test_offsetsrf_both_sides_solid_inside_refusal_leaves_doc_unchanged(self):
        # Solid=Yes: inside offset fails -> refused by name, boolean_occt not called, doc unchanged
        self._patch_both_sides(solid_neg_fail="inside offset exceeds curvature radius")
        ctx2 = _DocCtx()
        ctx2.model.add_object(_make_planar_surface_brep(z=0.0), name="C2")
        _, msg2, done2 = _drive_cmd(
            _commands.OffsetSrfCmd, ["Solid=Yes", "BothSides=Yes", "Distance=6", ""], ctx2, select=["C2"]
        )
        self.assertTrue(done2)
        self.assertIn("curvature radius", msg2)
        self.assertEqual(self.boolean_calls, [])
        self.assertEqual(ctx2.added, [])
        self.assertIsNotNone(ctx2.geom_by_name("C2"))

    def test_offsetsrf_both_sides_boolean_decline_leaves_doc_unchanged(self):
        # Solid=Yes: boolean_occt declines -> refused by name, nothing added, input preserved
        self._patch_both_sides(boolean_decline="the OCCT result was not airtight")
        ctx3 = _DocCtx()
        ctx3.model.add_object(_make_planar_surface_brep(z=0.0), name="C3")
        _, msg3, done3 = _drive_cmd(
            _commands.OffsetSrfCmd, ["Solid=Yes", "BothSides=Yes", "Distance=2", ""], ctx3, select=["C3"]
        )
        self.assertTrue(done3)
        self.assertIn("not airtight", msg3)
        self.assertEqual(ctx3.added, [])
        self.assertIsNotNone(ctx3.geom_by_name("C3"))

    def test_offsetsrf_polysurface_command_wiring_options_refusal_and_undo(self):
        # 1. Exact polysurface/solid offset records durable "offset" recipe and single Undo
        ctx = _DocCtx()
        box_recipe = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}
        ctx.model.add_object(_make_recipe_brep(box_recipe), name="Box1")
        _commands.OffsetSrfCmd._sticky_distance[0] = 1.0

        _, msg, done = _drive_cmd(_commands.OffsetSrfCmd, [""], ctx, select=["Box1"])
        self.assertTrue(done, msg)
        self.assertIn("Created", msg)
        self.assertEqual(ctx.undo.undo_names(), ["OffsetSrf"])
        self.assertEqual(len(ctx.model.removed_ids), 1)
        # The operand box is itself replayed from its recipe; exactly one OFFSET replay.
        offset_replays = [r for r in self.replayed_recipes if r.get("kind") == "offset"]
        self.assertEqual(len(offset_replays), 1)
        rec = offset_replays[-1]
        self.assertEqual(rec["kind"], "offset")
        self.assertEqual(rec["a"], box_recipe)
        self.assertAlmostEqual(rec["distance"], 1.0, places=12)
        self.assertTrue(rec["solid"])

        # 2. FlipAll negates distance and DeleteInput=No preserves input
        ctx2 = _DocCtx()
        ctx2.model.add_object(_make_recipe_brep(box_recipe), name="Box2")
        _, msg2, done2 = _drive_cmd(
            _commands.OffsetSrfCmd,
            ["DeleteInput=No", "Solid=No", "FlipAll", ""],
            ctx2,
            select=["Box2"],
        )
        self.assertTrue(done2, msg2)
        self.assertIsNotNone(ctx2.geom_by_name("Box2"))
        self.assertEqual(ctx2.model.removed_ids, [])
        self.assertAlmostEqual(self.replayed_recipes[-1]["distance"], -1.0, places=12)
        self.assertFalse(self.replayed_recipes[-1]["solid"])

        # 3. Corner=Round remains refused by name
        ctx3 = _DocCtx()
        ctx3.model.add_object(_make_recipe_brep(box_recipe), name="Box3")
        cmd3, msg3, done3 = _drive_cmd(
            _commands.OffsetSrfCmd, ["Corner=Round"], ctx3, select=["Box3"]
        )
        self.assertFalse(done3)
        self.assertIn("Corner", msg3)
        self.assertIn("not implemented", msg3)
        self.assertEqual(cmd3.opt["Corner"], "Sharp")

        # 4. Proxy-only brep (no master / no recipe) is refused by name with zero mutation
        ctx4 = _DocCtx()
        ctx4.model.add_object(_make_recipe_brep(None), name="ProxyBrep")
        _, msg4, done4 = _drive_cmd(_commands.OffsetSrfCmd, [""], ctx4, select=["ProxyBrep"])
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
    """Exact OCCT verification for #464 through the PRODUCTION route only.

    Every shape here is replayed by ``occt_backend.from_recipe`` (native
    geometry_core recipe replay, including ``narwhal_occt_adapter_replay_offset``);
    there is no Python offset engine and no test-side replay substitute.
    """

    def test_exact_box_drilled_hole_save_reload_replay(self):
        import tempfile
        import rhino3dm as r3
        from OCP.BRepAdaptor import BRepAdaptor_Surface
        from OCP.BRepGProp import BRepGProp
        from OCP.GeomAbs import GeomAbs_Cylinder
        from OCP.GProp import GProp_GProps
        from OCP.TopAbs import TopAbs_FACE
        from OCP.TopExp import TopExp_Explorer
        from OCP.TopoDS import TopoDS
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as occt

        def _ocp_volume(sh):
            props = GProp_GProps()
            BRepGProp.VolumeProperties_s(sh, props)
            return float(props.Mass())

        box_rec = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}
        cyl_rec = {"kind": "cylinder", "radius": 2.0, "height": 12.0,
                   "xform": [1, 0, 0, 5.0, 0, 1, 0, 5.0, 0, 0, 1, -1.0, 0, 0, 0, 1]}
        drilled_rec = {"kind": "boolean", "op": "DIFFERENCE", "a": box_rec, "b": cyl_rec}

        # 1. 10x10x10 box offset outward by +1 (sharp corners) -> 12x12x12, 6 PLANEs
        out_box = occt.from_recipe({"kind": "offset", "a": box_rec, "distance": 1.0, "solid": True})
        self.assertTrue(occt.is_airtight(out_box))
        self.assertTrue(occt.is_valid(out_box))
        self.assertEqual(occt.face_types(out_box), {"PLANE": 6})
        self.assertAlmostEqual(_ocp_volume(out_box), 12.0 ** 3, delta=1e-9)

        # 2. Drilled box (hole r=2) offset outward by +0.5 -> one exact CYLINDER r=1.5
        out_drilled = occt.from_recipe(
            {"kind": "offset", "a": drilled_rec, "distance": 0.5, "solid": True})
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

        # 3. Collapsing offset (box -6) is refused by name, not approximated
        with self.assertRaises(Exception) as refused:
            occt.from_recipe({"kind": "offset", "a": box_rec, "distance": -6.0, "solid": True})
        self.assertNotIsInstance(refused.exception, AssertionError)

        # 4. Command bridge on a recipe-bearing box: offset, save, reload, rehydrate, offset again
        box_brep = r3.Brep.CreateFromBox(
            r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(10, 10, 10))))
        kernel.record_recipe(box_brep, dict(box_rec))
        kernel.register_master(box_brep, occt.from_recipe(box_rec))
        off1 = bridge.offset_polysurface_occt(box_brep, 1.0, solid=True)
        rec1 = kernel.recipe_of(off1)
        self.assertEqual(rec1.get("kind"), "offset")
        self.assertEqual(rec1.get("a"), box_rec)
        self.assertAlmostEqual(_ocp_volume(kernel.master_of(off1)), 1728.0, delta=1e-9)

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
            self.assertEqual(occt.face_types(m1), {"PLANE": 6})
            self.assertAlmostEqual(_ocp_volume(m1), 1728.0, delta=1e-9)

            off2 = bridge.offset_polysurface_occt(reloaded, 0.5, solid=True)
            m2 = kernel.master_of(off2)
            self.assertIsNotNone(m2)
            self.assertEqual(occt.face_types(m2), {"PLANE": 6})
            self.assertAlmostEqual(_ocp_volume(m2), 13.0 ** 3, delta=1e-9)
            self.assertTrue(occt.is_airtight(m2))

        # 5. Proxy-only brep (no master, no recipe) refused by name
        proxy_only = r3.Brep.CreateFromBox(
            r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(2, 2, 2))))
        with patch.object(bridge, "record_exact_recipe", return_value=False):
            with self.assertRaisesRegex(ValueError, "proxy-only"):
                bridge.offset_polysurface_occt(proxy_only, 1.0, solid=True)


if _HAVE_RHINO3DM:
    class _HeadlessNarwhalContext(_commands.NarwhalContext):
        """Real NarwhalContext without Blender display rebuild."""

        def rebuild_display(self):
            pass


@unittest.skipUnless(_HAVE_REAL_OCCT_MODEL, _REAL_OCCT_SKIP_REASON)
class RealOcctShellEditThicknessTests(unittest.TestCase):
    """End-to-end real-OCCT + real-NarwhalModel acceptance tests (#402)."""

    def _make_bracket_ctx(self):
        m = _model.NarwhalModel()
        ctx = _HeadlessNarwhalContext(m)
        box = _bridge.make_box((0, 0, 0), (10, 10, 0), 10)
        shelled = _bridge.shell_occt(box, [(5, 5, 10)], 1.0)
        occt = _bridge._occt()
        vol_initial = occt.volume(_kernel.master_of(shelled))
        self.assertLess(abs(vol_initial - 424.0) / 424.0, 1e-9)
        self.assertTrue(occt.is_airtight(_kernel.master_of(shelled)))

        layer_idx = m.add_layer("Brackets", color=(40, 120, 220))
        self.assertGreaterEqual(layer_idx, 1)
        color = (220, 40, 20, 255)
        attrs = r3.ObjectAttributes()
        attrs.ObjectColor = color
        attrs.ColorSource = r3.ObjectColorSource.ColorFromObject
        attrs.SetUserString("part_no", "BRK-402")
        oid, _ = m.add_object(shelled, name="Bracket", layer_index=layer_idx, attributes=attrs)
        return m, ctx, oid, layer_idx, color

    def _assert_bracket(self, m, expected_id, layer_idx, color, expected_vol, expected_thickness):
        objs = list(m.file.Objects)
        self.assertEqual(len(objs), 1)
        fobj = objs[0]
        self.assertEqual(str(fobj.Attributes.Id), expected_id)
        self.assertEqual(fobj.Attributes.Name, "Bracket")
        self.assertEqual(fobj.Attributes.LayerIndex, layer_idx)
        self.assertEqual(fobj.Attributes.ObjectColor, color)
        self.assertEqual(fobj.Attributes.ColorSource, r3.ObjectColorSource.ColorFromObject)
        self.assertEqual(fobj.Attributes.GetUserString("part_no"), "BRK-402")
        master = _kernel.master_of(fobj.Geometry)
        self.assertIsNotNone(master)
        occt = _bridge._occt()
        vol = occt.volume(master)
        self.assertLess(abs(vol - expected_vol) / expected_vol, 1e-9, f"vol={vol}, want={expected_vol}")
        self.assertTrue(occt.is_airtight(master))
        recipe = _kernel.recipe_of(fobj.Geometry)
        self.assertEqual(recipe["kind"], "shell")
        self.assertAlmostEqual(recipe["thickness"], expected_thickness, places=12)

    def test_edit_thickness_in_place_exact_volume_attributes_undo_redo_and_save_reload(self):
        m, ctx, orig_id, layer_idx, color = self._make_bracket_ctx()

        _, msg, done = _drive_cmd(_commands.ShellCmd, ["EditThickness", "Bracket", "2"], ctx)
        self.assertTrue(done, msg)
        self._assert_bracket(m, orig_id, layer_idx, color, 712.0, 2.0)

        # Single Undo restores the 424 solid under the same Id and attributes
        self.assertEqual(ctx.undo_last(), "Shell")
        self._assert_bracket(m, orig_id, layer_idx, color, 424.0, 1.0)

        # Redo restores 712 again under the same Id and attributes
        self.assertEqual(ctx.redo_last(), "Shell")
        self._assert_bracket(m, orig_id, layer_idx, color, 712.0, 2.0)

        # Save + reload rebuilds from the updated recipe with volume 712
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "bracket.3dm")
            self.assertTrue(m.save(path))
            reloaded = _model.NarwhalModel.load(path)
            self._assert_bracket(reloaded, orig_id, layer_idx, color, 712.0, 2.0)

    def test_edit_thickness_delete_input_no_still_replaces_in_place(self):
        m, ctx, orig_id, layer_idx, color = self._make_bracket_ctx()

        _, msg, done = _drive_cmd(
            _commands.ShellCmd, ["DeleteInput=No", "EditThickness", "Bracket", "2"], ctx
        )
        self.assertTrue(done, msg)
        self._assert_bracket(m, orig_id, layer_idx, color, 712.0, 2.0)


class RealRhino3dmOffsetBothSidesTests(unittest.TestCase):
    def setUp(self):
        if not _HAVE_RHINO3DM:
            self.skipTest("rhino3dm not installed")
        native_offset_shell._reset_for_tests()

    def test_plane_and_cylinder_real_rhino3dm_both_sides_and_curvature_refusal(self):
        from narwhal3d import offset as _offset

        # 10x10 plane at z=0 with d=2 -> two planes at z=+2 and z=-2
        plane_srf = r3.PlaneSurface(
            r3.Plane.WorldXY(), r3.Interval(0.0, 10.0), r3.Interval(0.0, 10.0)
        ).ToNurbsSurface()
        dists = native_offset_shell.offset_srf_distances(2.0, both_sides=True, tolerance=1e-6)
        self.assertEqual(dists, (2.0, -2.0))
        plane_outs = [_offset.surface_offset(plane_srf, d) for d in dists]
        self.assertTrue(all(res.curve is not None for res in plane_outs))
        bbs = [res.curve.GetBoundingBox() for res in plane_outs]
        self.assertAlmostEqual(bbs[0].Min.Z, 2.0, places=9)
        self.assertAlmostEqual(bbs[0].Max.Z, 2.0, places=9)
        self.assertAlmostEqual(bbs[1].Min.Z, -2.0, places=9)
        self.assertAlmostEqual(bbs[1].Max.Z, -2.0, places=9)

        # Cylinder side face r=5, h=10 with d=2 -> two analytic cylindrical faces r=7 and r=3
        line = r3.LineCurve(r3.Point3d(5.0, 0.0, 0.0), r3.Point3d(5.0, 0.0, 10.0))
        rev = r3.RevSurface.Create(
            line, r3.Line(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(0.0, 0.0, 10.0)), 0.0, 2.0 * math.pi
        )
        cyl_ns = r3.Brep.CreateFromSurface(rev).Faces[0].ToNurbsSurface()
        cyl_outs = [_offset.surface_offset(cyl_ns, d) for d in dists]
        self.assertTrue(all(res.curve is not None for res in cyl_outs))
        for res, want_r in zip(cyl_outs, (7.0, 3.0)):
            brep = r3.Brep.CreateFromSurface(res.curve)
            self.assertEqual(len(brep.Faces), 1)
            self.assertFalse(brep.Faces[0].IsPlanar())
            du, dv = res.curve.Domain(0), res.curve.Domain(1)
            for k in range(8):
                u = du.T0 + (du.T1 - du.T0) * (k / 8.0)
                pt = res.curve.PointAt(u, 0.5 * (dv.T0 + dv.T1))
                self.assertAlmostEqual(math.hypot(pt.X, pt.Y), want_r, delta=1e-2)

        # d=6 > curvature radius (5) on the inside offset is refused by name
        dists_big = native_offset_shell.offset_srf_distances(6.0, both_sides=True, tolerance=1e-6)
        res_pos = _offset.surface_offset(cyl_ns, dists_big[0])
        res_neg = _offset.surface_offset(cyl_ns, dists_big[1])
        self.assertIsNotNone(res_pos.curve)
        self.assertIsNone(res_neg.curve)
        self.assertIn("radius of curvature", res_neg.warning)


if __name__ == "__main__":
    unittest.main(verbosity=2)
