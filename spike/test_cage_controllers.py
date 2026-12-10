"""CageEdit Line, Rectangle, and Box controller tests (Rust core + command wiring).

Requires a real Rust pure core (set NARWHAL_PURE_CORE). Works identically with or
without rhino3dm installed: native frame/deformation tests hit the real compiled Rust
library directly, and isolated command-wiring tests stub only the host boundary while
binding and restoring both sys.modules and narwhal3d package attributes cleanly.
"""
from __future__ import annotations

import importlib.util
import json
import math
import os
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]

try:
    import rhino3dm as _real_r3  # noqa: F401
    _HAVE_RHINO3DM = True
except ImportError:
    _HAVE_RHINO3DM = False


def _load_file(module_name: str, rel_path: str):
    spec = importlib.util.spec_from_file_location(module_name, str(ROOT / rel_path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[module_name] = mod
    spec.loader.exec_module(mod)
    return mod


# ---------------------------------------------------------------------------
# Lightweight host stubs for isolated command-wiring tests
# ---------------------------------------------------------------------------

class _FakePoint3d:
    def __init__(self, x=0.0, y=0.0, z=0.0):
        self.X, self.Y, self.Z = float(x), float(y), float(z)


class _FakePoint4d:
    def __init__(self, x=0.0, y=0.0, z=0.0, w=1.0):
        self.X, self.Y, self.Z, self.W = float(x), float(y), float(z), float(w)


class _FakeCommonObject:
    def __init__(self):
        self._user_strings = {}

    def SetUserString(self, key, value):
        self._user_strings[key] = value

    def GetUserString(self, key):
        return self._user_strings.get(key)

    def Encode(self):
        raise NotImplementedError

    @classmethod
    def Decode(cls, payload):
        kind = payload["kind"]
        if kind == "point":
            return _FakePoint(_FakePoint3d(*payload["pt"]))
        if kind == "nurbs_curve":
            return _FakeNurbsCurve(
                [tuple(p) for p in payload["pts"]],
                degree=payload["degree"],
                knots=list(payload["knots"]),
            )
        raise ValueError(f"unknown fake kind {kind!r}")


class _FakePoint(_FakeCommonObject):
    def __init__(self, location):
        super().__init__()
        self.Location = location

    def Encode(self):
        return {"kind": "point", "pt": [self.Location.X, self.Location.Y, self.Location.Z]}


class _FakeCurve(_FakeCommonObject):
    pass


class _FakeNurbsCurve(_FakeCurve):
    def __init__(self, points4d, degree=2, knots=None):
        super().__init__()
        self.Degree = int(degree)
        self.Knots = list(knots) if knots is not None else [0.0, 0.0, 0.5, 1.0, 1.0]
        self.Points = [_FakePoint4d(*p) for p in points4d]

    def ToNurbsCurve(self):
        return _FakeNurbsCurve(
            [(p.X, p.Y, p.Z, p.W) for p in self.Points],
            degree=self.Degree,
            knots=list(self.Knots),
        )

    def Encode(self):
        return {
            "kind": "nurbs_curve",
            "degree": self.Degree,
            "knots": list(self.Knots),
            "pts": [[p.X, p.Y, p.Z, p.W] for p in self.Points],
        }


class _FakePolylineCurve(_FakeCurve):
    def __init__(self, pts):
        super().__init__()
        self._pts = [_FakePoint3d(p.X, p.Y, p.Z) for p in pts]


class _FakeMesh(_FakeCommonObject):
    pass


class _FakeBrep(_FakeCommonObject):
    def __init__(self, is_surface=False, face_count=1):
        super().__init__()
        self.IsSurface = is_surface
        self.Faces = [object()] * face_count


def _make_fake_r3():
    mod = types.ModuleType("rhino3dm")
    mod.Point3d = _FakePoint3d
    mod.Point4d = _FakePoint4d
    mod.CommonObject = _FakeCommonObject
    mod.Point = _FakePoint
    mod.Curve = _FakeCurve
    mod.NurbsCurve = _FakeNurbsCurve
    mod.PolylineCurve = _FakePolylineCurve
    mod.Mesh = _FakeMesh
    mod.Brep = _FakeBrep
    return mod


def _make_fake_bridge():
    mod = types.ModuleType("narwhal3d.bridge")

    def control_points(geom):
        if isinstance(geom, _FakePolylineCurve):
            return [(p.X, p.Y, p.Z) for p in geom._pts]
        raise TypeError(f"unsupported fake geom {type(geom).__name__}")

    def set_control_point(geom, index, xyz):
        if isinstance(geom, _FakePolylineCurve) and 0 <= index < len(geom._pts):
            geom._pts[index] = _FakePoint3d(*xyz)
            return True
        return False

    def record_exact_recipe(brep):
        return brep

    mod.control_points = control_points
    mod.set_control_point = set_control_point
    mod.record_exact_recipe = record_exact_recipe
    return mod


def _make_fake_commands(cplane_mod, opts_mod):
    """Minimal Command state machine matching narwhal3d.commands.Command's contract."""
    mod = types.ModuleType("narwhal3d.commands")
    mod.POINT = "point"
    mod.DISTANCE = "distance"
    mod.OBJECTS_MULTI = "objects_multi"
    mod.COMMANDS = {}

    def parse_number(text):
        val = float(text)
        if not math.isfinite(val):
            raise ValueError("not finite")
        return val

    def parse_point(text, plane=None, last=None):
        parts = [float(s.strip()) for s in text.split(",")]
        if len(parts) == 2:
            parts.append(0.0)
        if len(parts) != 3 or not all(math.isfinite(c) for c in parts):
            raise ValueError(f"invalid point {text!r}")
        if plane is not None:
            return plane.to_world(*parts)
        return tuple(parts)

    class Command:
        name = ""
        description = ""
        steps = []
        options = ()
        preselect_names = 0
        cancel_on_empty_set = False
        records_undo = True

        def __init__(self):
            self.args = []
            self.step_index = 0
            self.steps = list(type(self).steps)
            self.opt = opts_mod.defaults(self.options)
            self.pending_option = None
            self.mode = None

        @property
        def prompt(self) -> str:
            if self.step_index >= len(self.steps):
                return ""
            return opts_mod.format_prompt(self.steps[self.step_index][0], self.options, self.opt)

        def _active_cplane(self, ctx):
            getter = getattr(ctx, "active_cplane", None)
            plane = getter() if callable(getter) else None
            return plane if plane is not None else cplane_mod.WORLD_TOP

        def _last_point(self):
            for value in reversed(self.args):
                if isinstance(value, tuple) and len(value) == 3:
                    return value
            return None

        def _parse_distance(self, text, ctx):
            stripped = (text or "").strip()
            try:
                return parse_number(stripped)
            except ValueError:
                pass
            base = self._last_point()
            pt = parse_point(stripped, self._active_cplane(ctx), base)
            return math.dist(base, pt)

        def on_mode(self, name, ctx):
            return f"{self.name}: the {name} option is not implemented yet", False

        def active_modes(self):
            return set()

        def _recorded(self, ctx, work):
            ctx.begin_undo(self.name)
            try:
                result = work()
            except Exception:
                ctx.abandon_undo()
                raise
            ctx.end_undo()
            return result

        def begin(self, ctx):
            if self.preselect_names and self.steps and self.steps[0][1] == mod.OBJECTS_MULTI:
                selected = list(ctx.selected_objects())
                if selected:
                    self.args.append([o.name for o in selected])
                    self.step_index += 1
            if self.step_index >= len(self.steps):
                return self._recorded(ctx, lambda: self.execute(ctx))
            return None, False

        def feed(self, text, ctx):
            return self._recorded(ctx, lambda: self._feed(text, ctx))

        def _feed(self, text, ctx):
            text = (text or "").strip()
            # Check MODE / VALUE options first when not a numeric answer to DISTANCE.
            if self.options and text:
                match = opts_mod.match(text, self.options, self.opt)
                if match is not None and match.status == opts_mod.BRANCH:
                    self.mode = match.option.name
                    return self.on_mode(match.option.name, ctx)
                if match is not None and match.status == opts_mod.SET:
                    self.opt[match.option.name] = match.value
                    return f"{match.option.name}={match.value}", False
            kind = self.steps[self.step_index][1]
            if kind == mod.OBJECTS_MULTI:
                if not text:
                    selected = [o.name for o in ctx.selected_objects()]
                    if not selected:
                        return "Cancelled", True
                    self.args.append(selected)
                else:
                    self.args.append([text])
            elif kind == mod.POINT:
                self.args.append(parse_point(text, self._active_cplane(ctx), self._last_point()))
            elif kind == mod.DISTANCE:
                self.args.append(self._parse_distance(text, ctx))
            self.step_index += 1
            if self.step_index >= len(self.steps):
                return self.execute(ctx)
            return None, False

    mod.parse_number = parse_number
    mod.parse_point = parse_point
    mod.Command = Command
    return mod


class _FakeModel:
    def __init__(self, named=()):
        self._objects = {}
        self._ids = {}
        self._next_id = 1
        for name, geom in named:
            self.add_object(geom, name)

    def add_object(self, geom, name):
        oid = f"id-{self._next_id}"
        self._next_id += 1
        self._objects[oid] = (name, geom)
        self._ids[name] = oid
        return oid, name

    def object_id_by_name(self, name):
        return self._ids.get(name)

    def geom_by_name(self, name):
        oid = self._ids.get(name)
        return self._objects[oid][1] if oid is not None else None

    def replace_geometry(self, oid, geom):
        if oid not in self._objects:
            return False
        name, _ = self._objects[oid]
        self._objects[oid] = (name, geom)
        return True

    def names(self):
        return list(self._ids.keys())

    def snapshot(self):
        return (dict(self._objects), dict(self._ids), self._next_id)

    def restore(self, snap):
        objs, ids, next_id = snap
        self._objects = dict(objs)
        self._ids = dict(ids)
        self._next_id = next_id


class _FakeCtx:
    def __init__(self, named=(), selection=(), plane=None):
        self.model = _FakeModel(named)
        self.selection = list(selection)
        self._plane = plane
        self.added = []
        self.undo_records = []
        self._undo_stack = []
        self._redo_stack = []
        self._open_undo = None
        self._open_before = None
        self._dirty = False

    def begin_undo(self, label):
        self._open_undo = label
        self._open_before = self.model.snapshot()
        self._dirty = False

    def abandon_undo(self):
        self._open_undo = None
        self._open_before = None
        self._dirty = False

    def end_undo(self):
        if self._open_undo is not None and self._dirty:
            self.undo_records.append(self._open_undo)
            self._undo_stack.append((self._open_undo, self._open_before, self.model.snapshot()))
            self._redo_stack.clear()
        self._open_undo = None
        self._open_before = None
        self._dirty = False

    def undo(self):
        if not self._undo_stack:
            return None
        label, before, after = self._undo_stack.pop()
        self.model.restore(before)
        self._redo_stack.append((label, before, after))
        return label

    def redo(self):
        if not self._redo_stack:
            return None
        label, before, after = self._redo_stack.pop()
        self.model.restore(after)
        self._undo_stack.append((label, before, after))
        return label

    def add_geometry(self, geom, base_name, layer_index=None):
        self._dirty = True
        nm = f"{base_name}_{len(self.added) + 1}"
        oid, _ = self.model.add_object(geom, nm)
        self.added.append(nm)
        return oid, nm

    def geom_by_name(self, name):
        return self.model.geom_by_name(name)

    def selected_objects(self):
        return [types.SimpleNamespace(name=n) for n in self.selection]

    def active_cplane(self):
        return self._plane


def _install_isolated_env(testcase: unittest.TestCase):
    """Load real native_cage, cage, surface_commands with isolated host stubs.

    Binds stubs onto BOTH sys.modules[...] and narwhal3d package attributes, and
    restores both cleanly via testcase.addCleanup (safe whether rhino3dm is present
    or absent).
    """
    managed_names = [
        "rhino3dm",
        "narwhal3d",
        "narwhal3d.cplane",
        "narwhal3d.options",
        "narwhal3d.bridge",
        "narwhal3d.commands",
        "narwhal3d.native_surface",
        "narwhal3d.native_cage",
        "narwhal3d.cage",
        "narwhal3d.surface_commands",
    ]
    saved_modules = {k: sys.modules.get(k) for k in managed_names}
    old_pkg = sys.modules.get("narwhal3d")
    saved_pkg_attrs = {}
    if old_pkg is not None:
        for attr in ("cplane", "options", "bridge", "commands", "native_surface",
                     "native_cage", "cage", "surface_commands"):
            if hasattr(old_pkg, attr):
                saved_pkg_attrs[attr] = getattr(old_pkg, attr)

    def _restore():
        for k, v in saved_modules.items():
            if v is None:
                sys.modules.pop(k, None)
            else:
                sys.modules[k] = v
        if old_pkg is not None:
            for attr in ("cplane", "options", "bridge", "commands", "native_surface",
                         "native_cage", "cage", "surface_commands"):
                if attr in saved_pkg_attrs:
                    setattr(old_pkg, attr, saved_pkg_attrs[attr])
                elif hasattr(old_pkg, attr):
                    delattr(old_pkg, attr)

    testcase.addCleanup(_restore)

    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules["narwhal3d"] = pkg

    fake_r3 = _make_fake_r3()
    sys.modules["rhino3dm"] = fake_r3

    cplane_mod = _load_file("narwhal3d.cplane", "narwhal3d/cplane.py")
    setattr(pkg, "cplane", cplane_mod)

    opts_mod = _load_file("narwhal3d.options", "narwhal3d/options.py")
    setattr(pkg, "options", opts_mod)

    bridge_mod = _make_fake_bridge()
    sys.modules["narwhal3d.bridge"] = bridge_mod
    setattr(pkg, "bridge", bridge_mod)

    commands_mod = _make_fake_commands(cplane_mod, opts_mod)
    sys.modules["narwhal3d.commands"] = commands_mod
    setattr(pkg, "commands", commands_mod)

    native_surface_mod = _load_file("narwhal3d.native_surface", "narwhal3d/native_surface.py")
    setattr(pkg, "native_surface", native_surface_mod)

    native_cage_mod = _load_file("narwhal3d.native_cage", "narwhal3d/native_cage.py")
    setattr(pkg, "native_cage", native_cage_mod)

    cage_mod = _load_file("narwhal3d.cage", "narwhal3d/cage.py")
    setattr(pkg, "cage", cage_mod)

    surface_mod = _load_file("narwhal3d.surface_commands", "narwhal3d/surface_commands.py")
    setattr(pkg, "surface_commands", surface_mod)

    return types.SimpleNamespace(
        r3=fake_r3,
        cplane=cplane_mod,
        options=opts_mod,
        bridge=bridge_mod,
        commands=commands_mod,
        native_surface=native_surface_mod,
        native_cage=native_cage_mod,
        cage=cage_mod,
        surface_commands=surface_mod,
    )


class NativeControllerFrameTests(unittest.TestCase):
    """Direct tests of the compiled Rust controller-frame ABI via native_cage."""

    def setUp(self):
        self.env = _install_isolated_env(self)
        self.native = self.env.native_cage
        if not self.native.available() or not self.native.controller_available():
            self.fail("real Rust pure core with controller ABI required; set NARWHAL_PURE_CORE")

    def test_line_frame_true_1d_and_3d_captive_displacement(self):
        # True 1D cubic Line: 4 x 1 x 1 (only 4 cage points, degree (3, 0, 0)).
        frame = self.native.line_frame((0, 0, 0), (10, 0, 0), degree=3, count=4)
        self.assertIsNotNone(frame)
        origin, axes, deg, cnt = frame
        self.assertEqual(cnt, [4, 1, 1])
        self.assertEqual(deg, [3, 0, 0])
        rest = self.native.rest_points(origin, axes, deg, cnt)
        self.assertEqual(len(rest), 4)

        # Genuinely 3D captive points with nonzero extent in BOTH perpendicular directions (Y, Z).
        pts3d = [
            (0.0, -2.5, 1.25),
            (2.5, 4.0, -3.5),
            (5.0, -1.75, 6.0),
            (7.5, 3.25, -2.0),
            (10.0, 1.5, 4.5),
        ]
        # Rest identity: q == q_rest => p' == p to machine precision for arbitrary 3D captives.
        rest_out = self.native.deform(origin, axes, deg, cnt, rest, pts3d)
        for p, q in zip(pts3d, rest_out):
            for c in range(3):
                self.assertAlmostEqual(q[c], p[c], places=13)

        # Cubic displacement: move q[1] by (0, 2, 8) -> p' = p + B_1(u) * (0, 2, 8),
        # where B_1(u) = 3 u (1 - u)^2, preserving exact perpendicular offsets (y, z).
        moved = list(rest)
        moved[1] = (moved[1][0], moved[1][1] + 2.0, moved[1][2] + 8.0)
        deformed = self.native.deform(origin, axes, deg, cnt, moved, [*pts3d, (12.0, 3.0, -4.0)])
        for p, q in zip(pts3d, deformed[:-1]):
            u = p[0] / 10.0
            b1 = 3.0 * u * (1.0 - u) ** 2
            self.assertAlmostEqual(q[0], p[0], places=12)
            self.assertAlmostEqual(q[1], p[1] + 2.0 * b1, places=12)
            self.assertAlmostEqual(q[2], p[2] + 8.0 * b1, places=12)
        # Point outside u in [0, 1] stays unchanged.
        self.assertEqual(deformed[-1], (12.0, 3.0, -4.0))

        # Oblique 3D line (1,2,3)->(7,10,3) (length 10, dir (0.6,0.8,0)) with 3D point offset
        # in both perpendicular directions: +3*(-0.8,0.6,0) and -5*(0,0,1) at u=0.25 -> (0.1,5.8,-2.0).
        ob_frame = self.native.line_frame((1, 2, 3), (7, 10, 3), degree=1, count=2)
        self.assertIsNotNone(ob_frame)
        ob_origin, ob_axes, ob_deg, ob_cnt = ob_frame
        self.assertEqual(ob_cnt, [2, 1, 1])
        self.assertEqual(ob_deg, [1, 0, 0])
        ob_rest = self.native.rest_points(ob_origin, ob_axes, ob_deg, ob_cnt)
        self.assertEqual(len(ob_rest), 2)
        ob_moved = [ob_rest[0], (ob_rest[1][0] + 4.0, ob_rest[1][1] - 8.0, ob_rest[1][2] + 12.0)]
        p_ob = (0.1, 5.8, -2.0)
        ob_def = self.native.deform(ob_origin, ob_axes, ob_deg, ob_cnt, ob_moved, [p_ob])[0]
        self.assertAlmostEqual(ob_def[0], 1.1, places=12)
        self.assertAlmostEqual(ob_def[1], 3.8, places=12)
        self.assertAlmostEqual(ob_def[2], 1.0, places=12)

        # Degenerate coincident line endpoints -> None.
        self.assertIsNone(self.native.line_frame((1, 2, 3), (1, 2, 3), degree=1, count=2))

    def test_rectangle_frame_true_2d_and_3d_captive_displacement(self):
        top = ((1, 0, 0), (0, 1, 0), (0, 0, 1))
        frame = self.native.rectangle_frame(
            (10, 8, 0), (2, 2, 0), top, degrees=(1, 1), counts=(2, 2),
        )
        self.assertIsNotNone(frame)
        origin, axes, deg, cnt = frame
        self.assertEqual(origin, (2.0, 2.0, 0.0))
        self.assertEqual(cnt, [2, 2, 1])
        self.assertEqual(deg, [1, 1, 0])
        rest = self.native.rest_points(origin, axes, deg, cnt)
        self.assertEqual(len(rest), 4)

        # Genuinely 3D captive points with nonzero X, Y, AND positive/negative Z offsets.
        pts3d = [
            (4.0, 6.5, -3.25),  # u=0.25, v=0.75
            (6.0, 5.0, 4.5),    # u=0.50, v=0.50
            (8.0, 3.5, 1.75),   # u=0.75, v=0.25
        ]
        # Rest identity: exact for arbitrary 3D captives regardless of Z offset.
        rest_out = self.native.deform(origin, axes, deg, cnt, rest, pts3d)
        for p, q in zip(pts3d, rest_out):
            for c in range(3):
                self.assertAlmostEqual(q[c], p[c], places=13)

        # Lift corner (1,0,0) (index 1) by +8 in Z so swapping u and v fails:
        # p' = (x, y, z + 8 * u * (1 - v)), preserving exact out-of-plane Z offset.
        moved = list(rest)
        moved[1] = (moved[1][0], moved[1][1], moved[1][2] + 8.0)
        deformed = self.native.deform(origin, axes, deg, cnt, moved, [*pts3d, (20.0, 5.0, 4.5)])
        for p, q in zip(pts3d, deformed[:-1]):
            u = (p[0] - 2.0) / 8.0
            v = (p[1] - 2.0) / 6.0
            self.assertAlmostEqual(q[0], p[0], places=12)
            self.assertAlmostEqual(q[1], p[1], places=12)
            self.assertAlmostEqual(q[2], p[2] + 8.0 * u * (1.0 - v), places=12)
        self.assertEqual(deformed[-1], (20.0, 5.0, 4.5))

        # Bicubic 4 x 4 x 1 rectangle has only 16 cage points (not 64) and preserves 3D Z.
        c_frame = self.native.rectangle_frame((0, 0, 0), (8, 8, 0), top, degrees=(3, 3), counts=(4, 4))
        self.assertIsNotNone(c_frame)
        c_origin, c_axes, c_deg, c_cnt = c_frame
        self.assertEqual(c_cnt, [4, 4, 1])
        self.assertEqual(c_deg, [3, 3, 0])
        c_rest = self.native.rest_points(c_origin, c_axes, c_deg, c_cnt)
        self.assertEqual(len(c_rest), 16)
        c_moved = list(c_rest)
        c_moved[1 + 4 * 1] = (c_moved[5][0], c_moved[5][1], c_moved[5][2] + 8.0)
        c_def = self.native.deform(c_origin, c_axes, c_deg, c_cnt, c_moved, [(4.0, 4.0, -7.25)])[0]
        self.assertAlmostEqual(c_def[0], 4.0, places=12)
        self.assertAlmostEqual(c_def[1], 4.0, places=12)
        self.assertAlmostEqual(c_def[2], -7.25 + 8.0 * 0.375 ** 2, places=12)

        # Degenerate zero-width rectangle -> None.
        self.assertIsNone(self.native.rectangle_frame((2, 2, 0), (2, 8, 0), top, (1, 1), (2, 2)))

    def test_box_frame_signed_height_and_cplane(self):
        top = ((1, 0, 0), (0, 1, 0), (0, 0, 1))
        frame = self.native.box_frame(
            (10, 6, 5), (2, 2, 5), -4.0, top, degrees=(1, 1, 1), counts=(2, 2, 2)
        )
        self.assertIsNotNone(frame)
        origin, axes, deg, cnt = frame
        self.assertEqual(origin, (2.0, 2.0, 1.0))
        self.assertEqual(axes, [[8.0, 0.0, 0.0], [0.0, 4.0, 0.0], [0.0, 0.0, 4.0]])
        self.assertEqual(cnt, [2, 2, 2])
        rest = self.native.rest_points(origin, axes, deg, cnt)
        moved = list(rest)
        moved[7] = (moved[7][0], moved[7][1], moved[7][2] + 8.0)
        # Asymmetric point (4.0, 4.0, 4.0) in [2..10]x[2..6]x[1..5] -> (u=0.25, v=0.5, w=0.75).
        # Lifting corner (1,1,1) by +8 lifts it by 8 * 0.25 * 0.5 * 0.75 = 0.75 -> z = 4.75
        # (inverted w = 1 - 0.75 would give 4.25).
        deformed = self.native.deform(origin, axes, deg, cnt, moved, [(4.0, 4.0, 4.0)])
        self.assertAlmostEqual(deformed[0][2], 4.75, places=12)

        # Zero height -> None.
        self.assertIsNone(self.native.box_frame((0, 0, 0), (4, 4, 0), 0.0, top, (1, 1, 1), (2, 2, 2)))


class CageEditControllerCommandTests(unittest.TestCase):
    """Isolated command-wiring tests for Line, Rectangle, Box, and BoundingBox."""

    def setUp(self):
        self.env = _install_isolated_env(self)

    def _rational_3d_curve(self):
        # Genuinely 3D weighted degree-2 curve: nonzero extent in X, Y, AND Z,
        # with non-unit weight sqrt(0.5) on middle CV.
        w = math.sqrt(0.5)
        return self.env.r3.NurbsCurve(
            [
                (2.0, 3.0, -2.5, 1.0),
                (4.0 * w, 6.5 * w, 4.0 * w, w),
                (10.0, 2.0, -1.5, 1.0),
            ],
            degree=2,
            knots=[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        )

    def _move_cage_point(self, ctx, cage_name, lattice_index, delta):
        geom = ctx.geom_by_name(cage_name)
        binding = self.env.cage.binding_of(geom)
        order = self.env.cage.serpentine(binding["counts"])
        vertex = order.index(lattice_index)
        pts = self.env.bridge.control_points(geom)
        x, y, z = pts[vertex]
        dx, dy, dz = delta
        self.assertTrue(self.env.bridge.set_control_point(geom, vertex, (x + dx, y + dy, z + dz)))
        return self.env.cage.refresh(ctx.model, geom)

    def test_options_and_mode_prompts_hide_irrelevant_axes(self):
        cmd = self.env.surface_commands.CageEditCmd()
        by_name = {o.name: o for o in cmd.options}
        for name in ("BoundingBox", "Line", "Rectangle", "Box"):
            self.assertNotIn("not implemented", by_name[name].help.lower())
        self.assertIn("Limited", cmd.description)

        ctx = _FakeCtx([("dot", self.env.r3.Point(self.env.r3.Point3d(1, 1, 1)))], selection=[])
        cmd.begin(ctx)
        cmd.feed("Line", ctx)
        line_prompt = cmd.prompt
        self.assertIn("PointCountX", line_prompt)
        self.assertIn("DegreeX", line_prompt)
        for hidden in ("PointCountY", "PointCountZ", "DegreeY", "DegreeZ"):
            self.assertNotIn(hidden, line_prompt)

        cmd.feed("Rectangle", ctx)
        rect_prompt = cmd.prompt
        for shown in ("PointCountX", "PointCountY", "DegreeX", "DegreeY"):
            self.assertIn(shown, rect_prompt)
        for hidden in ("PointCountZ", "DegreeZ"):
            self.assertNotIn(hidden, rect_prompt)

        msg, _ = cmd.feed("Box", ctx)
        box_prompt = cmd.prompt
        for shown in ("PointCountX", "PointCountY", "PointCountZ",
                      "DegreeX", "DegreeY", "DegreeZ"):
            self.assertIn(shown, box_prompt)
        self.assertIn("outside the box", msg.lower())

    def test_line_controller_deforms_3d_curve_preserving_offsets_structure_and_undo_redo(self):
        curve = self._rational_3d_curve()
        ctx = _FakeCtx([("crv", curve)], selection=[])
        cmd = self.env.surface_commands.CageEditCmd()
        cmd.opt["PointCountX"] = 2
        cmd.opt["DegreeX"] = 1

        msg, done = cmd.begin(ctx)
        self.assertFalse(done)
        msg, done = cmd.feed("Line", ctx)
        self.assertFalse(done)
        self.assertEqual(cmd.active_modes(), {"Line"})
        self.assertIn("Line controller", msg)

        msg, done = cmd.feed("crv", ctx)
        self.assertFalse(done)
        self.assertEqual(cmd.steps[cmd.step_index][0], "Start of line:")

        msg, done = cmd.feed("2,0,0", ctx)
        self.assertFalse(done)
        self.assertEqual(cmd.steps[cmd.step_index][0], "End of line:")

        msg, done = cmd.feed("10,0,0", ctx)
        self.assertTrue(done)
        self.assertEqual(ctx.added, ["Cage_1"])
        self.assertEqual(ctx.undo_records, ["CageEdit"])

        # True 1D line cage: 2 x 1 x 1 (only 2 cage points) even for a 3D captive!
        binding = self.env.cage.binding_of(ctx.geom_by_name("Cage_1"))
        self.assertEqual(binding["counts"], [2, 1, 1])
        self.assertEqual(binding["degrees"], [1, 0, 0])
        self.assertEqual(len(self.env.bridge.control_points(ctx.geom_by_name("Cage_1"))), 2)

        # One Undo step removes the cage; Redo restores it.
        self.assertEqual(ctx.undo(), "CageEdit")
        self.assertIsNone(ctx.geom_by_name("Cage_1"))
        self.assertEqual(ctx.model.names(), ["crv"])
        self.assertEqual(ctx.redo(), "CageEdit")
        self.assertIsNotNone(ctx.geom_by_name("Cage_1"))

        # Lift endpoint q[1] by (0, 2, 4): each 3D CV moves by u * (0, 2, 4) where u=(x-2)/8,
        # preserving exact perpendicular offsets in BOTH Y and Z.
        self.assertEqual(self._move_cage_point(ctx, "Cage_1", 1, (0.0, 2.0, 4.0)), 1)
        moved = ctx.geom_by_name("crv")
        self.assertEqual(moved.Degree, curve.Degree)
        self.assertEqual(moved.Knots, curve.Knots)
        w = math.sqrt(0.5)
        self.assertAlmostEqual(moved.Points[1].W, w, places=15)
        expected = [
            (2.0, 3.0, -2.5),               # u=0.0
            (4.0, 6.5 + 0.5, 4.0 + 1.0),    # u=0.25 -> dy=0.5, dz=1.0
            (10.0, 2.0 + 2.0, -1.5 + 4.0),  # u=1.0 -> dy=2.0, dz=4.0
        ]
        for idx, (ex, ey, ez) in enumerate(expected):
            cp = moved.Points[idx]
            self.assertAlmostEqual(cp.X / cp.W, ex, places=12)
            self.assertAlmostEqual(cp.Y / cp.W, ey, places=12)
            self.assertAlmostEqual(cp.Z / cp.W, ez, places=12)

    def test_line_1d_zero_axes_save_reload_round_trip_deforms_3d_captive(self):
        curve = self._rational_3d_curve()
        ctx = _FakeCtx([("crv", curve)], selection=[])
        cmd = self.env.surface_commands.CageEditCmd()
        cmd.opt["PointCountX"] = 2
        cmd.opt["DegreeX"] = 1

        cmd.begin(ctx)
        cmd.feed("Line", ctx)
        cmd.feed("crv", ctx)
        cmd.feed("2,0,0", ctx)
        msg, done = cmd.feed("10,0,0", ctx)
        self.assertTrue(done)
        self.assertEqual(ctx.added, ["Cage_1"])

        # Serialize the saved 1D Line cage (vertices + CAGE_KEY JSON) and captive object,
        # confirming [0, 0, 0] perpendicular axes in the persisted binding.
        orig_cage = ctx.geom_by_name("Cage_1")
        saved_json = orig_cage.GetUserString(self.env.cage.CAGE_KEY)
        self.assertIsNotNone(saved_json)
        saved_binding = json.loads(saved_json)
        self.assertEqual(saved_binding["axes"][1], [0.0, 0.0, 0.0])
        self.assertEqual(saved_binding["axes"][2], [0.0, 0.0, 0.0])
        self.assertEqual(saved_binding["counts"], [2, 1, 1])
        self.assertEqual(saved_binding["degrees"], [1, 0, 0])
        saved_cage_pts = list(self.env.bridge.control_points(orig_cage))
        saved_captive_id = saved_binding["captives"][0]["id"]
        saved_captive_payload = json.loads(json.dumps(ctx.geom_by_name("crv").Encode()))

        # Reload into a brand-new model/context from the serialized state.
        reloaded_ctx = _FakeCtx()
        reloaded_crv = self.env.r3.CommonObject.Decode(saved_captive_payload)
        reloaded_ctx.model._objects[saved_captive_id] = ("crv", reloaded_crv)
        reloaded_ctx.model._ids["crv"] = saved_captive_id
        reloaded_cage = self.env.r3.PolylineCurve(
            [self.env.r3.Point3d(*p) for p in saved_cage_pts]
        )
        reloaded_cage.SetUserString(self.env.cage.CAGE_KEY, saved_json)
        reloaded_ctx.model.add_object(reloaded_cage, "Cage_1")

        # Deform after reload: 3D captive points far off the line must still deform
        # (not be treated as outside the domain).
        self.assertEqual(self._move_cage_point(reloaded_ctx, "Cage_1", 1, (0.0, -4.0, 8.0)), 1)
        moved = reloaded_ctx.geom_by_name("crv")
        self.assertEqual(moved.Degree, curve.Degree)
        self.assertEqual(moved.Knots, curve.Knots)
        self.assertAlmostEqual(moved.Points[1].W, math.sqrt(0.5), places=15)
        expected = [
            (2.0, 3.0, -2.5),               # u=0.0
            (4.0, 6.5 - 1.0, 4.0 + 2.0),    # u=0.25 -> dy=-1.0, dz=2.0
            (10.0, 2.0 - 4.0, -1.5 + 8.0),  # u=1.0 -> dy=-4.0, dz=8.0
        ]
        for idx, (ex, ey, ez) in enumerate(expected):
            cp = moved.Points[idx]
            self.assertAlmostEqual(cp.X / cp.W, ex, places=12)
            self.assertAlmostEqual(cp.Y / cp.W, ey, places=12)
            self.assertAlmostEqual(cp.Z / cp.W, ez, places=12)

    def test_rectangle_controller_deforms_3d_curve_preserving_z_offsets_and_undo_redo(self):
        curve = self._rational_3d_curve()
        ctx = _FakeCtx([("crv", curve)], selection=[])
        cmd = self.env.surface_commands.CageEditCmd()
        for k, v in [("PointCountX", 2), ("PointCountY", 2), ("DegreeX", 1), ("DegreeY", 1)]:
            cmd.opt[k] = v

        cmd.begin(ctx)
        msg, done = cmd.feed("Rectangle", ctx)
        self.assertFalse(done)
        self.assertEqual(cmd.active_modes(), {"Rectangle"})
        cmd.feed("crv", ctx)
        cmd.feed("2,2,0", ctx)
        msg, done = cmd.feed("10,8,0", ctx)
        self.assertTrue(done)
        self.assertEqual(ctx.added, ["Cage_1"])
        self.assertEqual(ctx.undo_records, ["CageEdit"])

        # True 2D rectangle cage: 2 x 2 x 1 (only 4 cage points) even for a 3D captive!
        binding = self.env.cage.binding_of(ctx.geom_by_name("Cage_1"))
        self.assertEqual(binding["counts"], [2, 2, 1])
        self.assertEqual(binding["degrees"], [1, 1, 0])
        self.assertEqual(len(self.env.bridge.control_points(ctx.geom_by_name("Cage_1"))), 4)

        # One Undo step removes the cage; Redo restores it.
        self.assertEqual(ctx.undo(), "CageEdit")
        self.assertIsNone(ctx.geom_by_name("Cage_1"))
        self.assertEqual(ctx.redo(), "CageEdit")
        self.assertIsNotNone(ctx.geom_by_name("Cage_1"))

        # Lift corner (1,0,0) (index 1) by +8 in Z: p' = (x, y, z + 8*u*(1-v)),
        # preserving exact positive and negative out-of-plane Z offsets.
        self.assertEqual(self._move_cage_point(ctx, "Cage_1", 1, (0.0, 0.0, 8.0)), 1)
        moved = ctx.geom_by_name("crv")
        self.assertEqual(moved.Degree, curve.Degree)
        self.assertEqual(moved.Knots, curve.Knots)
        self.assertAlmostEqual(moved.Points[1].W, math.sqrt(0.5), places=15)
        expected = [
            (2.0, 3.0, -2.5),               # u=0.0, v=1/6 -> dz=0
            (4.0, 6.5, 4.0 + 0.5),          # u=0.25, v=0.75 -> dz=8*0.25*0.25=0.5
            (10.0, 2.0, -1.5 + 8.0),        # u=1.0, v=0.0 -> dz=8.0
        ]
        for idx, (ex, ey, ez) in enumerate(expected):
            cp = moved.Points[idx]
            self.assertAlmostEqual(cp.X / cp.W, ex, places=12)
            self.assertAlmostEqual(cp.Y / cp.W, ey, places=12)
            self.assertAlmostEqual(cp.Z / cp.W, ez, places=12)

    def test_box_controller_height_typed_and_picked_point_axis_constraint_and_undo_redo(self):
        # Asymmetric dot at (4.0, 6.5, 3.0) -> (u=0.25, v=0.75, w=0.75) in [2..10]x[2..8]x[0..4].
        pt = self.env.r3.Point(self.env.r3.Point3d(4.0, 6.5, 3.0))
        ctx = _FakeCtx([("dot", pt)], selection=[])
        cmd = self.env.surface_commands.CageEditCmd()
        for k, v in [("PointCountX", 2), ("PointCountY", 2), ("PointCountZ", 2),
                     ("DegreeX", 1), ("DegreeY", 1), ("DegreeZ", 1)]:
            cmd.opt[k] = v

        cmd.begin(ctx)
        mode_msg, _ = cmd.feed("Box", ctx)
        self.assertEqual(cmd.active_modes(), {"Box"})
        self.assertIn("outside the box", mode_msg.lower())
        cmd.feed("dot", ctx)
        cmd.feed("2,2,0", ctx)
        cmd.feed("10,8,0", ctx)
        # At height step, axis_constraint constrains to CPlane normal.
        constraint = cmd.axis_constraint(self.env.cplane.WORLD_TOP)
        self.assertIsNotNone(constraint)
        self.assertEqual(constraint[1], (0.0, 0.0, 1.0))

        # Pick a 3D point instead of typing a scalar height -> signed Z projection = 4.0.
        msg, done = cmd.feed("2,2,4", ctx)
        self.assertTrue(done)
        self.assertIn("outside the box", msg.lower())
        self.assertEqual(ctx.added, ["Cage_1"])
        self.assertEqual(ctx.undo_records, ["CageEdit"])

        # One Undo step removes the Box cage; Redo restores it.
        self.assertEqual(ctx.undo(), "CageEdit")
        self.assertIsNone(ctx.geom_by_name("Cage_1"))
        self.assertEqual(ctx.redo(), "CageEdit")
        self.assertIsNotNone(ctx.geom_by_name("Cage_1"))

        binding = self.env.cage.binding_of(ctx.geom_by_name("Cage_1"))
        self.assertEqual(binding["counts"], [2, 2, 2])
        # Corner (1,1,1) is lattice index 7; lifting by +8 lifts dot by 8*0.25*0.75*0.75 = 1.125.
        self.assertEqual(self._move_cage_point(ctx, "Cage_1", 7, (0.0, 0.0, 8.0)), 1)
        self.assertAlmostEqual(ctx.geom_by_name("dot").Location.Z, 4.125, places=12)

    def test_degenerate_picks_and_trimmed_breps_refused_cleanly_without_undo(self):
        trimmed = self.env.r3.Brep(is_surface=False, face_count=1)
        solid = self.env.r3.Brep(is_surface=False, face_count=6)
        pt = self.env.r3.Point(self.env.r3.Point3d(1.0, 1.0, 0.0))

        # Trimmed & solid captives refused by name in Line, Rectangle, and Box.
        for mode, picks in [
            ("Line", ("0,0,0", "4,0,0")),
            ("Rectangle", ("0,0,0", "4,4,0")),
            ("Box", ("0,0,0", "4,4,0", "4")),
        ]:
            for name, geom in [("trimmed", trimmed), ("solid", solid)]:
                with self.subTest(mode=mode, captive=name):
                    ctx = _FakeCtx([(name, geom)], selection=[])
                    cmd = self.env.surface_commands.CageEditCmd()
                    cmd.begin(ctx)
                    cmd.feed(mode, ctx)
                    cmd.feed(name, ctx)
                    for pick in picks:
                        msg, done = cmd.feed(pick, ctx)
                    self.assertTrue(done)
                    self.assertIn("not implemented yet", msg)
                    self.assertEqual(ctx.added, [])
                    self.assertEqual(ctx.undo_records, [])

        # Degenerate picks refused cleanly with no cage created and no undo record.
        for mode, picks in [
            ("Line", ("1,1,0", "1,1,0")),
            ("Rectangle", ("0,0,0", "0,5,0")),
            ("Box", ("0,0,0", "4,4,0", "0")),
        ]:
            with self.subTest(degenerate=mode):
                ctx = _FakeCtx([("dot", pt)], selection=[])
                cmd = self.env.surface_commands.CageEditCmd()
                cmd.begin(ctx)
                cmd.feed(mode, ctx)
                cmd.feed("dot", ctx)
                for pick in picks:
                    msg, done = cmd.feed(pick, ctx)
                self.assertTrue(done)
                self.assertIn(f"{mode} controller", msg)
                self.assertEqual(ctx.added, [])
                self.assertEqual(ctx.undo_records, [])

    def test_missing_rust_controller_abi_refuses_without_fallback(self):
        pt = self.env.r3.Point(self.env.r3.Point3d(1.0, 1.0, 0.0))
        ctx = _FakeCtx([("dot", pt)], selection=[])
        cmd = self.env.surface_commands.CageEditCmd()
        orig = self.env.native_cage._bind_controller
        self.env.native_cage._bind_controller = lambda: None
        try:
            cmd.begin(ctx)
            cmd.feed("Box", ctx)
            cmd.feed("dot", ctx)
            cmd.feed("0,0,0", ctx)
            cmd.feed("4,4,0", ctx)
            msg, done = cmd.feed("4", ctx)
        finally:
            self.env.native_cage._bind_controller = orig
        self.assertTrue(done)
        self.assertIn("Rust pure core", msg)
        self.assertEqual(ctx.added, [])
        self.assertEqual(ctx.undo_records, [])


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__])
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if not result.wasSuccessful():
        sys.exit(1)
    print(f"CAGE CONTROLLERS PASSED (rhino3dm={'present' if _HAVE_RHINO3DM else 'absent'})")
