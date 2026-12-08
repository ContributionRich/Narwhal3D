"""Focused tests for the shared SubCrv input helper, Rust ABI, and command wiring.

Runs in two modes automatically:
1. Full host/CI mode (when ``rhino3dm`` is available): exercises real openNURBS
   curves, ``curve_inputs``, ``DivideCmd``/``OffsetCmd`` ``SubCrv`` execution,
   live ``preview``, undo boundaries, and refusals on all 13 declaring commands.
2. Pure-Python + native DLL mode (when ``rhino3dm`` is unavailable on Windows
   hosts): runs real ``narwhal_pure_core`` DLL ABI/parity/refusal/NURBS-trim
   tests plus isolated mock-SDK command-wiring tests with full ``sys.modules``
   and ``narwhal3d`` attribute restoration.
"""
from __future__ import annotations

import ast
from contextlib import contextmanager
import importlib
import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

try:
    import rhino3dm as _real_r3
except ImportError:
    _real_r3 = None


def _default_native_lib():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return Path(os.environ["NARWHAL_PURE_CORE"])
    if sys.platform == "win32":
        name = "narwhal_pure_core.dll"
    elif sys.platform == "darwin":
        name = "libnarwhal_pure_core.dylib"
    else:
        name = "libnarwhal_pure_core.so"
    for candidate in (
        ROOT / "narwhal3d" / "native" / name,
        ROOT / "native" / "pure_core" / "target" / "release" / name,
        ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / name,
    ):
        if candidate.is_file():
            return candidate
    return None


def _ensure_native_env():
    if "NARWHAL_PURE_CORE" not in os.environ:
        found = _default_native_lib()
        if found is not None:
            os.environ["NARWHAL_PURE_CORE"] = str(found)


@contextmanager
def _isolated_narwhal_modules(*, extra_modules=None):
    """Load/test narwhal3d submodules without leaking sys.modules or pkg attrs."""
    saved_modules = dict(sys.modules)
    existing_pkg = sys.modules.get("narwhal3d")
    saved_pkg_dict = dict(existing_pkg.__dict__) if existing_pkg is not None else None
    try:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules["narwhal3d"] = pkg
        if extra_modules:
            for name, mod in extra_modules.items():
                sys.modules[name] = mod
        yield pkg
    finally:
        for key in list(sys.modules):
            if key not in saved_modules:
                sys.modules.pop(key, None)
        for key, value in saved_modules.items():
            sys.modules[key] = value
        if existing_pkg is not None and saved_pkg_dict is not None:
            existing_pkg.__dict__.clear()
            existing_pkg.__dict__.update(saved_pkg_dict)


def _eval_nurbs(order, knots, cvs, rational, t):
    """Independent de Boor reference evaluator in Python for DLL parity checks."""
    d = order - 1
    n_cvs = len(cvs) // 4
    span = d - 1
    for i in range(d - 1, n_cvs - 1):
        if knots[i] <= t <= knots[i + 1]:
            span = i
            if t < knots[i + 1]:
                break
    work = [list(cvs[4 * (span - d + 1 + j):4 * (span - d + 1 + j + 1)]) for j in range(order)]
    # OpenNURBS knots drop the redundant first and last knot (len = cv_count + order - 2).
    # Shift index by +1 relative to full clamped knot vector, so k_full[i + 1] = knots[i].
    for r in range(1, order):
        for j in range(d, r - 1, -1):
            ki = span - d + 1 + j
            left = knots[ki - 1]
            right = knots[ki + order - r - 1]
            alpha = 0.0 if right == left else (t - left) / (right - left)
            for c in range(4):
                work[j][c] = (1.0 - alpha) * work[j - 1][c] + alpha * work[j][c]
    pt = work[d]
    if rational and pt[3] != 0.0:
        return (pt[0] / pt[3], pt[1] / pt[3], pt[2] / pt[3])
    return (pt[0], pt[1], pt[2])


class NativeSubCrvTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        _ensure_native_env()
        with _isolated_narwhal_modules():
            cls.ns = importlib.import_module("narwhal3d.native_subcrv")
            cls.ns._reset_for_tests()
        # Re-import fresh in isolated scope per test helper; keep standalone module ref
        cls._saved_env = os.environ.get("NARWHAL_PURE_CORE")

    def setUp(self):
        if self._saved_env is not None:
            os.environ["NARWHAL_PURE_CORE"] = self._saved_env
        self.ns._reset_for_tests()

    def test_native_library_required_no_silent_fallback(self):
        self.assertTrue(self.ns.available(), "narwhal_pure_core must be built for SubCrv tests")
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            self.ns._reset_for_tests()
            with self.assertRaises(self.ns.NativeSubCrvError):
                self.ns.plan_interval(0.0, 10.0, 1.0, 4.0)
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_lib_does_not_exist")}):
            self.ns._reset_for_tests()
            with self.assertRaises(self.ns.NativeSubCrvError):
                self.ns.plan_interval(0.0, 10.0, 1.0, 4.0)

    def test_open_interval_normalization_and_refusals(self):
        wrapped, intervals = self.ns.plan_interval(2.0, 10.0, 8.0, 3.5, closed=False)
        self.assertFalse(wrapped)
        self.assertEqual(intervals, [(3.5, 8.0)])

        for bad_args in (
            (2.0, 10.0, 4.0, 4.0),
            (2.0, 10.0, 4.0, 4.0 + 1e-13),
            (2.0, 10.0, 1.9, 5.0),
            (2.0, 10.0, 5.0, 10.1),
            (2.0, 10.0, float("nan"), 5.0),
            (10.0, 2.0, 3.0, 5.0),
        ):
            with self.subTest(bad_args=bad_args), self.assertRaises(self.ns.SubCrvInputError):
                self.ns.plan_interval(*bad_args, closed=False)

        with self.assertRaises(self.ns.SubCrvInputError):
            self.ns.plan_interval(2.0, 10.0, 3.0, 6.0, closed=False, mode=self.ns.MODE_WRAP)

    def test_closed_curve_shortest_arc_and_seam_wrap(self):
        # Direct shorter arc
        wrapped, intervals = self.ns.plan_interval(0.0, 8.0, 3.0, 1.0, closed=True)
        self.assertFalse(wrapped)
        self.assertEqual(intervals, [(1.0, 3.0)])

        # Shorter arc wraps across seam [7, 8] + [0, 1]
        wrapped, intervals = self.ns.plan_interval(0.0, 8.0, 1.0, 7.0, closed=True)
        self.assertTrue(wrapped)
        self.assertEqual(intervals, [(7.0, 8.0), (0.0, 1.0)])

        # Seam coincidence (t_min and t_max) is refused
        with self.assertRaises(self.ns.SubCrvInputError):
            self.ns.plan_interval(0.0, 8.0, 0.0, 8.0, closed=True)

        # Explicit side parameter overrides shortest arc
        wrapped, intervals = self.ns.plan_interval(
            0.0, 8.0, 1.0, 7.0, closed=True, mode=self.ns.MODE_SIDE_PARAM, side_t=4.0
        )
        self.assertFalse(wrapped)
        self.assertEqual(intervals, [(1.0, 7.0)])

    def test_rational_nurbs_trim_dll_parity(self):
        w = math.sqrt(0.5)
        knots = [0.0, 0.0, 1.0, 1.0]
        cvs = [1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0]
        tk, tc = self.ns.trim_nurbs_arrays(3, knots, cvs, True, 0.25, 0.75)
        self.assertEqual(tk[0], 0.25)
        self.assertEqual(tk[-1], 0.75)
        self.assertEqual(len(tc) % 4, 0)
        for i in range(11):
            t = 0.25 + 0.5 * (i / 10.0)
            p_src = _eval_nurbs(3, knots, cvs, True, t)
            p_trim = _eval_nurbs(3, tk, tc, True, t)
            self.assertLess(math.dist(p_src, p_trim), 1e-12)
        # Radius of the quarter-circle arc stays exactly 1.0 at trimmed endpoints
        p0 = _eval_nurbs(3, tk, tc, True, 0.25)
        p1 = _eval_nurbs(3, tk, tc, True, 0.75)
        self.assertAlmostEqual(math.hypot(p0[0], p0[1]), 1.0, places=12)
        self.assertAlmostEqual(math.hypot(p1[0], p1[1]), 1.0, places=12)


class _MockPoint3d:
    def __init__(self, x, y, z):
        self.X = float(x)
        self.Y = float(y)
        self.Z = float(z)

    def DistanceTo(self, other):
        return math.dist((self.X, self.Y, self.Z), (other.X, other.Y, other.Z))


class _MockInterval:
    def __init__(self, t0, t1):
        self.T0 = float(t0)
        self.T1 = float(t1)


class _MockCurve:
    IsValid = True

    def __init__(self, p0, p1, domain=(0.0, 10.0), closed=False):
        self.p0 = tuple(float(v) for v in p0)
        self.p1 = tuple(float(v) for v in p1)
        self.Domain = _MockInterval(*domain)
        self.IsClosed = bool(closed)
        self.Degree = 1
        self.trimmed_history = []

    @property
    def PointAtStart(self):
        return _MockPoint3d(*self.p0)

    @property
    def PointAtEnd(self):
        return _MockPoint3d(*self.p1)

    def PointAt(self, t):
        t0, t1 = self.Domain.T0, self.Domain.T1
        s = (float(t) - t0) / (t1 - t0)
        if self.IsClosed:
            ang = 2.0 * math.pi * s
            return _MockPoint3d(math.cos(ang), math.sin(ang), 0.0)
        return _MockPoint3d(*(self.p0[i] + s * (self.p1[i] - self.p0[i]) for i in range(3)))

    def Duplicate(self):
        return _MockCurve(self.p0, self.p1, (self.Domain.T0, self.Domain.T1), self.IsClosed)

    def Trim(self, a, b):
        self.trimmed_history.append((a, b))
        pa = self.PointAt(a)
        pb = self.PointAt(b)
        return _MockCurve((pa.X, pa.Y, pa.Z), (pb.X, pb.Y, pb.Z), (a, b), closed=False)

    def IsLinear(self):
        return not self.IsClosed

    def GetBoundingBox(self):
        xs = [self.p0[0], self.p1[0]]
        ys = [self.p0[1], self.p1[1]]
        zs = [self.p0[2], self.p1[2]]
        if self.IsClosed:
            xs, ys, zs = [-1.0, 1.0], [-1.0, 1.0], [0.0, 0.0]
        return types.SimpleNamespace(
            Min=_MockPoint3d(min(xs), min(ys), min(zs)),
            Max=_MockPoint3d(max(xs), max(ys), max(zs)),
        )


class _MockPolyCurve(_MockCurve):
    def __init__(self):
        super().__init__((0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 1.0), closed=False)
        self.segments = []

    def Append(self, seg):
        self.segments.append(seg)
        self.p0 = (self.segments[0].PointAtStart.X, self.segments[0].PointAtStart.Y, self.segments[0].PointAtStart.Z)
        self.p1 = (self.segments[-1].PointAtEnd.X, self.segments[-1].PointAtEnd.Y, self.segments[-1].PointAtEnd.Z)
        return True

    def PointAt(self, t):
        if len(self.segments) == 1:
            return self.segments[0].PointAt(t)
        idx = 0 if t < 0.5 else 1
        s = (t * 2.0) if idx == 0 else ((t - 0.5) * 2.0)
        seg = self.segments[idx]
        return seg.PointAt(seg.Domain.T0 + s * (seg.Domain.T1 - seg.Domain.T0))


def _build_mock_r3():
    r3 = types.ModuleType("rhino3dm")
    r3.Point3d = _MockPoint3d
    r3.Interval = _MockInterval
    r3.Curve = _MockCurve
    r3.PolyCurve = _MockPolyCurve
    r3.PolylineCurve = type("PolylineCurve", (_MockCurve,), {})
    r3.LineCurve = type("LineCurve", (_MockCurve,), {})
    r3.NurbsCurve = type("NurbsCurve", (_MockCurve,), {})
    r3.Brep = type("Brep", (), {})
    r3.Extrusion = type("Extrusion", (), {})
    r3.Surface = type("Surface", (), {})
    r3.Point = type("Point", (), {"__init__": lambda self, pt: setattr(self, "Location", pt)})
    r3.Mesh = type("Mesh", (), {})
    r3.Transform = type("Transform", (), {"__init__": lambda self, v=1.0: None})
    r3.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
    return r3


def _load_ui_step_helpers(commands_mod, opts_mod, app_state):
    """Compile the real modal step predicates from ``narwhal3d/ui.py`` without bpy."""
    ui_path = ROOT / "narwhal3d" / "ui.py"
    tree = ast.parse(ui_path.read_text(encoding="utf-8"), filename=str(ui_path))
    wanted = {
        "_subcrv_stage",
        "_prompt_segments_for",
        "_wants_point",
        "typed_size_cursor",
        "_hover_target",
        "_answer_objects_step_with_click",
        "_at_selection_step",
    }
    selected = [
        node for node in tree.body
        if isinstance(node, ast.FunctionDef) and node.name in wanted
    ]
    missing = wanted - {node.name for node in selected}
    if missing:
        raise AssertionError(f"Missing expected UI helpers in narwhal3d/ui.py: {sorted(missing)}")
    mod_ast = ast.Module(body=selected, type_ignores=[])
    ast.fix_missing_locations(mod_ast)
    ns = {
        "commands": commands_mod,
        "opts": opts_mod,
        "app_state": app_state,
        "subobject": types.SimpleNamespace(EDGE="Edge", FACE="Face"),
        "_last_click_hit": None,
        "_mock_hover_name": "L1",
        "pick_brep_part": lambda *args, **kwargs: None,
        "_sweep_selection_command": lambda: None,
        "object_pick_location": lambda *args: None,
        "_command_axis_constraint": lambda cmd, area: None,
        "active_pane_area": lambda: None,
        "get_cplane": lambda area: types.SimpleNamespace(zaxis=(0.0, 0.0, 1.0)),
        "active_cplane": lambda: types.SimpleNamespace(zaxis=(0.0, 0.0, 1.0)),
    }
    ns["_hover_object"] = lambda area, space, region, rx, ry: ns.get("_mock_hover_name")
    exec(compile(mod_ast, str(ui_path), "exec"), ns)  # noqa: S102
    return ns


class MockSubCrvCommandTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        _ensure_native_env()

    def _run_with_isolated_mocks(self, fn):
        r3 = _build_mock_r3()

        def mock_closest_point_on_curve(curve, point, tolerance=None):
            t0, t1 = curve.Domain.T0, curve.Domain.T1
            px, py, pz = point
            if curve.IsClosed:
                ang = math.atan2(py, px)
                if ang < 0:
                    ang += 2.0 * math.pi
                t = t0 + (t1 - t0) * (ang / (2.0 * math.pi))
                pt = curve.PointAt(t)
                q = (pt.X, pt.Y, pt.Z)
                return types.SimpleNamespace(t=t, point=q, distance=math.dist(point, q))
            ax, ay, az = curve.p0
            bx, by, bz = curve.p1
            dx, dy, dz = bx - ax, by - ay, bz - az
            dd = dx * dx + dy * dy + dz * dz
            s = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy + (pz - az) * dz) / dd))
            t = t0 + s * (t1 - t0)
            q = (ax + s * dx, ay + s * dy, az + s * dz)
            return types.SimpleNamespace(t=t, point=q, distance=math.dist(point, q))

        nearest_stub = types.ModuleType("narwhal3d.nearest")
        nearest_stub.closest_point_on_curve = mock_closest_point_on_curve

        bridge_stub = types.ModuleType("narwhal3d.bridge")
        bridge_stub.sample_curve = lambda curve, n: [
            curve.PointAt(curve.Domain.T0 + (curve.Domain.T1 - curve.Domain.T0) * (i / n))
            for i in range(n + 1)
        ]
        bridge_stub.sample_curve_xyz = lambda curve, n: [
            (p.X, p.Y, p.Z) for p in bridge_stub.sample_curve(curve, n)
        ]
        bridge_stub.curve_ends = lambda curve: (
            (curve.PointAtStart.X, curve.PointAtStart.Y, curve.PointAtStart.Z),
            (curve.PointAtEnd.X, curve.PointAtEnd.Y, curve.PointAtEnd.Z),
        )
        bridge_stub.make_point = lambda pos: r3.Point(_MockPoint3d(*pos))
        bridge_stub.distance_to_curve = lambda curve, pt: mock_closest_point_on_curve(curve, pt).distance
        bridge_stub.distance_to_samples = lambda samples, pt: min(math.dist(s, pt) for s in samples)

        def mock_offset_curve(curve, d, **kwargs):
            s0 = (curve.PointAtStart.X, curve.PointAtStart.Y + d, curve.PointAtStart.Z)
            s1 = (curve.PointAtEnd.X, curve.PointAtEnd.Y + d, curve.PointAtEnd.Z)
            return types.SimpleNamespace(curve=_MockCurve(s0, s1), exact=True, warning="")

        bridge_stub.offset_curve = mock_offset_curve
        bridge_stub.LOFT_STYLES = ("Normal", "Loose", "Tight", "StraightSections")

        # Lightweight stubs for modules imported at top-level by narwhal3d.commands
        dummy_names = (
            "narwhal3d.coil",
            "narwhal3d.conics",
            "narwhal3d.catenary",
            "narwhal3d.tween",
            "narwhal3d.handlecurve",
            "narwhal3d.nurbs_data",
            "narwhal3d.gumball",
            "narwhal3d.native_command",
            "narwhal3d.native_document_adapter",
            "narwhal3d.native_metadata",
            "narwhal3d.model",
            "narwhal3d.undo",
            "narwhal3d.project",
            "narwhal3d.extend",
            "narwhal3d.named_cplanes",
            "narwhal3d.analysis",
            "narwhal3d.units",
            "narwhal3d.selection_state",
            "narwhal3d.document_clipboard",
            "narwhal3d.user_text",
            "narwhal3d.grid_settings",
            "narwhal3d.layer_states",
            "narwhal3d.alias_table",
            "narwhal3d.isolate_state",
        )
        extras = {
            "rhino3dm": r3,
            "narwhal3d.nearest": nearest_stub,
            "narwhal3d.bridge": bridge_stub,
        }
        for name in dummy_names:
            mod = types.ModuleType(name)
            if name == "narwhal3d.units":
                mod.document_tolerance = lambda model=None: 0.01
            elif name == "narwhal3d.native_command":
                for attr in (
                    "COMMAND_POINT",
                    "COMMAND_DELETE",
                    "COMMAND_HIDE",
                    "COMMAND_LOCK",
                    "COMMAND_SHOW",
                    "COMMAND_UNLOCK",
                    "COMMAND_MOVE",
                    "COMMAND_LINE",
                    "COMMAND_COPY",
                    "COMMAND_ROTATE",
                    "COMMAND_SCALE",
                    "COMMAND_MIRROR",
                    "COMMAND_CIRCLE",
                    "EFFECT_CREATE_POINT",
                    "EFFECT_DELETE_OBJECTS",
                    "EFFECT_HIDE_OBJECTS",
                    "EFFECT_LOCK_OBJECTS",
                    "EFFECT_SHOW_HIDDEN",
                    "EFFECT_UNLOCK_LOCKED",
                    "EFFECT_TRANSLATE_OBJECTS",
                    "EFFECT_CREATE_LINE",
                    "EFFECT_COPY_OBJECTS",
                    "EFFECT_TRANSFORM_OBJECTS",
                    "EFFECT_COPY_TRANSFORMED",
                    "EFFECT_CREATE_CIRCLE",
                ):
                    setattr(mod, attr, 0)
            elif name == "narwhal3d.grid_settings":
                mod.ACTIVE = "ActiveViewport"
                mod.ALL = "AllViewports"
            elif name == "narwhal3d.selection_state":
                mod.begin_command = lambda model: None
                mod._entry = lambda model: {"current": []}
                mod.last_batch = lambda model: []
                mod.previous_selection = lambda model: []
            elif name == "narwhal3d.native_document_adapter":
                mod.enabled = lambda: False
            extras[name] = mod

        with _isolated_narwhal_modules(extra_modules=extras):
            ci = importlib.import_module("narwhal3d.curve_inputs")
            preview = importlib.import_module("narwhal3d.preview")
            opts_mod = importlib.import_module("narwhal3d.options")
            commands = importlib.import_module("narwhal3d.commands")
            ns = importlib.import_module("narwhal3d.native_subcrv")
            ns._reset_for_tests()
            return fn(r3, ci, preview, commands, ns, opts_mod)

    def _make_ctx(self, r3, geoms):
        added = []
        undo_notes = []
        state = {"selected": [], "undo_depth": 0, "abandoned": 0}

        class Undo:
            def abandon(self):
                state["abandoned"] += 1
                state["undo_depth"] = 0

        class Ctx:
            def __init__(self):
                self.undo = Undo()
                self.model = types.SimpleNamespace(
                    file=types.SimpleNamespace(
                        Objects=[
                            types.SimpleNamespace(
                                Attributes=types.SimpleNamespace(Name=nm, LayerIndex=3, Mode=0),
                                Geometry=geom,
                            )
                            for nm, geom in geoms.items()
                        ]
                    ),
                    object_id_by_name=lambda nm: f"id-{nm}" if nm in geoms else None,
                )

            def geom_by_name(self, name):
                return geoms.get(name)

            def selected_objects(self):
                return [types.SimpleNamespace(name=n) for n in state["selected"]]

            def select_by_names(self, names):
                state["selected"] = list(names)

            def add_geometry(self, geom, prefix, layer=0):
                idx = len(added) + 1
                name = f"{prefix}{idx}"
                added.append((name, geom, layer))
                return f"id-{idx}", name

            def note_change(self, label):
                undo_notes.append(label)

            def begin_undo(self, label):
                state["undo_depth"] += 1

            def end_undo(self):
                state["undo_depth"] = max(0, state["undo_depth"] - 1)

        return Ctx(), state, added, undo_notes

    def test_divide_and_offset_subcrv_flow_preview_refusals_and_13_commands(self):
        def body(r3, ci, preview, commands, ns, _opts_mod):
            line = _MockCurve((0.0, 0.0, 0.0), (10.0, 0.0, 0.0), domain=(0.0, 10.0))
            circle = _MockCurve((1.0, 0.0, 0.0), (1.0, 0.0, 0.0), domain=(0.0, 8.0), closed=True)
            pt_obj = r3.Point(_MockPoint3d(1.0, 2.0, 0.0))
            geoms = {"L1": line, "C1": circle, "P1": pt_obj}

            # 1. DivideCmd with SubCrv (un-preselected): only points on [2, 6] are created,
            #    source curve L1 is untouched, live preview draws while picking second point.
            ctx, state, added, undo_notes = self._make_ctx(r3, geoms)
            cmd = commands.DivideCmd()
            self.assertTrue(cmd.accepts_subcrv)
            cmd.begin(ctx)
            msg, done = cmd.feed("SubCrv", ctx)
            self.assertFalse(done)
            self.assertTrue(cmd.prompt.startswith("Select curve for SubCrv"))
            msg, done = cmd.feed("P1", ctx)
            self.assertFalse(done)
            self.assertIn("not a curve", msg)
            msg, done = cmd.feed("L1", ctx)
            self.assertFalse(done)
            self.assertTrue(cmd.prompt.startswith("First point on sub-curve"))
            msg, done = cmd.feed("20,20,0", ctx)
            self.assertFalse(done)
            self.assertIn("not on the curve", msg)
            msg, done = cmd.feed("2,0,0", ctx)
            self.assertFalse(done)
            self.assertTrue(cmd.prompt.startswith("Second point on sub-curve"))
            # Live preview while cursor moves over second point
            segs = preview.segments("divide", cmd.args, (6.0, 0.0, 0.0), object(),
                                    resolve=ctx.geom_by_name, cmd=cmd)
            self.assertEqual(len(segs), 1)
            self.assertAlmostEqual(segs[0][0][0], 2.0, places=9)
            self.assertAlmostEqual(segs[0][-1][0], 6.0, places=9)
            # Coincident second point is refused cleanly
            msg, done = cmd.feed("2,0,0", ctx)
            self.assertFalse(done)
            self.assertIn("coincide", msg)
            # Valid second point completes SubCrv and advances to Number of segments
            msg, done = cmd.feed("6,0,0", ctx)
            self.assertFalse(done)
            self.assertTrue(cmd.prompt.startswith("Number of segments"))
            self.assertEqual(cmd._subcrv_result.source_id, "id-L1")
            self.assertEqual(cmd._subcrv_result.intervals, ((2.0, 6.0),))
            # Toggling Split=Yes after SubCrv is refused by name
            msg, done = cmd.feed("Split=Yes", ctx)
            self.assertFalse(done)
            self.assertIn("Divide: Split with SubCrv", msg)
            self.assertFalse(cmd.opt["Split"])
            # Feed 2 segments -> 3 points at x=2, 4, 6 on layer 3
            msg, done = cmd.feed("2", ctx)
            self.assertTrue(done)
            self.assertEqual(len(added), 3)
            xs = [g.Location.X for _, g, _ in added]
            self.assertEqual(xs, [2.0, 4.0, 6.0])
            self.assertEqual((line.Domain.T0, line.Domain.T1), (0.0, 10.0))
            self.assertEqual(undo_notes, ["Divide"])

            # 1b. DivideCmd WITHOUT SubCrv behaves identically to before
            ctx, state, added, undo_notes = self._make_ctx(r3, geoms)
            state["selected"] = ["L1"]
            cmd = commands.DivideCmd()
            cmd.begin(ctx)
            msg, done = cmd.feed("2", ctx)
            self.assertTrue(done)
            self.assertEqual([g.Location.X for _, g, _ in added], [0.0, 5.0, 10.0])

            # 2. OffsetCmd with preselected curve + SubCrv: offsets trimmed span [2, 6],
            #    leaves source curve untouched, previews offset of trimmed span.
            ctx, state, added, undo_notes = self._make_ctx(r3, geoms)
            state["selected"] = ["L1"]
            cmd = commands.OffsetCmd()
            cmd.begin(ctx)
            msg, done = cmd.feed("SubCrv", ctx)
            self.assertFalse(done)
            self.assertTrue(cmd.prompt.startswith("First point on sub-curve"))
            cmd.feed("2,0,0", ctx)
            msg, done = cmd.feed("6,0,0", ctx)
            self.assertFalse(done)
            self.assertIn("Side to offset", cmd.prompt)
            segs = preview.segments("offset", cmd.args, (4.0, 3.0, 0.0), object(),
                                    resolve=ctx.geom_by_name, cmd=cmd)
            self.assertEqual(len(segs), 1)
            self.assertAlmostEqual(segs[0][0][0], 2.0, places=9)
            self.assertAlmostEqual(segs[0][-1][0], 6.0, places=9)
            msg, done = cmd.feed("4,2,0", ctx)
            self.assertTrue(done)
            self.assertEqual(len(added), 1)
            out_curve = added[0][1]
            self.assertEqual((out_curve.PointAtStart.X, out_curve.PointAtEnd.X), (2.0, 6.0))
            self.assertEqual((out_curve.PointAtStart.Y, out_curve.PointAtEnd.Y), (1.0, 1.0))

            # 3. Closed curve seam-wrap through curve_inputs.extract_subcurve_from_points -> Rust
            sub_closed = ci.extract_subcurve_from_points(
                circle,
                (math.cos(0.25 * math.pi), math.sin(0.25 * math.pi), 0.0),
                (math.cos(1.75 * math.pi), math.sin(1.75 * math.pi), 0.0),
                source_id="id-C1",
                source_name="C1",
            )
            self.assertTrue(sub_closed.wrapped)
            self.assertEqual(len(sub_closed.intervals), 2)
            self.assertIsInstance(sub_closed.curve, r3.PolyCurve)

            # 4. All 13 SubCrv-declaring commands: 2 opted-in, 11 explicitly refuse by name
            declaring = (
                commands.ConicCmd,
                commands.CurveThroughPolylineCmd,
                commands.OffsetCmd,
                commands.MoveCmd,
                commands.Rotate3DCmd,
                commands.ScaleCmd,
                commands.MirrorCmd,
                commands.DivideCmd,
                commands.AngleCmd,
                commands.RadiusCmd,
                commands.DiameterCmd,
                commands.IntersectCmd,
                commands.BlendCrvCmd,
            )
            opted = {cls.name for cls in declaring if cls.accepts_subcrv}
            self.assertEqual(opted, {"Divide", "Offset"})
            for cls in declaring:
                self.assertTrue(any(o.name == "SubCrv" for o in cls.options), cls.name)
                if cls.accepts_subcrv:
                    continue
                c = cls()
                msg, done = c.on_mode("SubCrv", ctx)
                self.assertFalse(done, cls.name)
                self.assertIn(cls.name, msg)
                self.assertIn("not implemented yet", msg)

        self._run_with_isolated_mocks(body)

    def test_ui_step_predicates_prompt_segments_and_hover_across_subcrv_stages(self):
        def body(r3, ci, preview, commands, ns, opts_mod):
            line = _MockCurve((0.0, 0.0, 0.0), (10.0, 0.0, 0.0), domain=(0.0, 10.0))
            geoms = {"L1": line}
            ctx, state, _added, _undo_notes = self._make_ctx(r3, geoms)

            fed_lines = []
            app_state = types.SimpleNamespace(
                active_command=None,
                input_buffer="5",
                history=[],
                feed_line=lambda txt: (
                    fed_lines.append(txt),
                    app_state.active_command.feed(txt, ctx),
                ),
            )
            ui_ns = _load_ui_step_helpers(commands, opts_mod, app_state)

            # 1. Un-preselected DivideCmd: curve -> start -> end -> NUMBER
            dcmd = commands.DivideCmd()
            dcmd.begin(ctx)
            app_state.active_command = dcmd
            dcmd.feed("SubCrv", ctx)
            self.assertEqual(dcmd._subcrv_state["stage"], "curve")
            self.assertFalse(ui_ns["_wants_point"](dcmd))
            self.assertTrue(ui_ns["_at_selection_step"](dcmd))
            self.assertEqual(ui_ns["_hover_target"](dcmd, None, None, None, 0, 0), ("object", "L1"))
            self.assertTrue(
                ui_ns["_prompt_segments_for"](dcmd)[0][0].startswith("Select curve for SubCrv")
            )

            # Even if step_index is past len(steps), 'curve' stage still selects/hovers objects.
            saved_idx = dcmd.step_index
            dcmd.step_index = len(dcmd.steps) + 1
            self.assertTrue(ui_ns["_at_selection_step"](dcmd))
            self.assertEqual(ui_ns["_hover_target"](dcmd, None, None, None, 0, 0), ("object", "L1"))
            dcmd.step_index = saved_idx

            # Viewport click during 'curve' stage feeds the curve name into SubCrv.
            ui_ns["_last_click_hit"] = "L1"
            ui_ns["_answer_objects_step_with_click"](None, None, None, 0, 0)
            self.assertEqual(fed_lines, ["L1"])
            self.assertEqual(dcmd._subcrv_state["stage"], "start")

            # During 'start': wants point, NOT selection step, no object hover, no object click-feed.
            self.assertTrue(ui_ns["_wants_point"](dcmd))
            self.assertFalse(ui_ns["_at_selection_step"](dcmd))
            self.assertIsNone(ui_ns["_hover_target"](dcmd, None, None, None, 0, 0))
            self.assertTrue(
                ui_ns["_prompt_segments_for"](dcmd)[0][0].startswith("First point on sub-curve")
            )
            ui_ns["_last_click_hit"] = "L1"
            self.assertIsNone(ui_ns["_answer_objects_step_with_click"](None, None, None, 0, 0))
            self.assertEqual(fed_lines, ["L1"])

            dcmd.feed("2,0,0", ctx)
            self.assertEqual(dcmd._subcrv_state["stage"], "end")
            self.assertTrue(ui_ns["_wants_point"](dcmd))
            self.assertFalse(ui_ns["_at_selection_step"](dcmd))
            self.assertIsNone(ui_ns["_hover_target"](dcmd, None, None, None, 0, 0))
            self.assertTrue(
                ui_ns["_prompt_segments_for"](dcmd)[0][0].startswith("Second point on sub-curve")
            )
            ui_ns["_last_click_hit"] = "L1"
            self.assertIsNone(ui_ns["_answer_objects_step_with_click"](None, None, None, 0, 0))
            self.assertEqual(fed_lines, ["L1"])

            # After second point, DivideCmd returns to NUMBER step.
            dcmd.feed("6,0,0", ctx)
            self.assertIsNone(dcmd._subcrv_state)
            self.assertFalse(ui_ns["_wants_point"](dcmd))
            self.assertFalse(ui_ns["_at_selection_step"](dcmd))
            self.assertTrue(
                ui_ns["_prompt_segments_for"](dcmd)[0][0].startswith("Number of segments")
            )

            # 2. Preselected OffsetCmd (at DISTANCE step 1): SubCrv suppresses typed_size_cursor,
            #    pending_option takes precedence over _subcrv_state, and finishing restores DISTANCE.
            state["selected"] = ["L1"]
            ocmd = commands.OffsetCmd()
            ocmd.begin(ctx)
            app_state.active_command = ocmd
            ocmd.feed("SubCrv", ctx)
            self.assertEqual(ocmd._subcrv_state["stage"], "start")
            self.assertTrue(ui_ns["_wants_point"](ocmd))
            self.assertFalse(ui_ns["_at_selection_step"](ocmd))
            self.assertIsNone(ui_ns["_hover_target"](ocmd, None, None, None, 0, 0))
            self.assertIsNone(ui_ns["typed_size_cursor"](ocmd, (4.0, 1.0, 0.0)))

            # Pending bare option while SubCrv is active overrides prompt/point/selection.
            ocmd.pending_option = next(o for o in ocmd.options if o.name == "Distance")
            self.assertFalse(ui_ns["_wants_point"](ocmd))
            self.assertFalse(ui_ns["_at_selection_step"](ocmd))
            self.assertIsNone(ui_ns["_hover_target"](ocmd, None, None, None, 0, 0))
            self.assertEqual(
                ui_ns["_prompt_segments_for"](ocmd),
                opts_mod.value_prompt_segments(ocmd.pending_option),
            )
            ocmd.pending_option = None

            ocmd.feed("2,0,0", ctx)
            ocmd.feed("6,0,0", ctx)
            self.assertIsNone(ocmd._subcrv_state)
            self.assertTrue(ui_ns["_wants_point"](ocmd))
            self.assertIn("Side to offset", ui_ns["_prompt_segments_for"](ocmd)[0][0])

        self._run_with_isolated_mocks(body)

    def test_sys_modules_cleanly_restored_after_mock_isolation(self):
        before = set(sys.modules.keys())
        self._run_with_isolated_mocks(lambda *args: None)
        self.assertEqual(set(sys.modules.keys()), before)


if _real_r3 is not None:
    class RealSdkSubCrvTests(unittest.TestCase):
        @classmethod
        def setUpClass(cls):
            _ensure_native_env()
            cls._iso_cm = _isolated_narwhal_modules()
            cls.pkg = cls._iso_cm.__enter__()
            cls.ci = importlib.import_module("narwhal3d.curve_inputs")
            cls.commands = importlib.import_module("narwhal3d.commands")
            cls.preview = importlib.import_module("narwhal3d.preview")

        @classmethod
        def tearDownClass(cls):
            cls._iso_cm.__exit__(None, None, None)

        def test_exact_rational_nurbs_and_closed_circle_subcrv(self):
            arc = _real_r3.NurbsCurve.CreateFromArc(_real_r3.Arc(
                _real_r3.Point3d(2, 0, 0),
                _real_r3.Point3d(math.sqrt(2), math.sqrt(2), 0),
                _real_r3.Point3d(0, 2, 0),
            ))
            sub = self.ci.extract_subcurve_from_points(
                arc, (2.0, 0.0, 0.0), (math.sqrt(2), math.sqrt(2), 0.0), source_name="Arc"
            )
            nc = sub.curve.ToNurbsCurve()
            self.assertEqual(nc.Degree, arc.Degree)
            self.assertTrue(nc.IsRational)
            self.assertLess(sub.curve.PointAtStart.DistanceTo(_real_r3.Point3d(2, 0, 0)), 1e-6)
            self.assertLess(
                sub.curve.PointAtEnd.DistanceTo(_real_r3.Point3d(math.sqrt(2), math.sqrt(2), 0)),
                1e-6,
            )
            # Closed circle wrapping across seam (t=0)
            circle = _real_r3.Circle(2.0).ToNurbsCurve()
            wrapped = self.ci.extract_subcurve_from_points(
                circle,
                (2.0 * math.cos(0.25 * math.pi), 2.0 * math.sin(0.25 * math.pi), 0.0),
                (2.0 * math.cos(1.75 * math.pi), 2.0 * math.sin(1.75 * math.pi), 0.0),
                source_name="Circle",
            )
            self.assertTrue(wrapped.wrapped)
            self.assertEqual(len(wrapped.intervals), 2)
            self.assertTrue(wrapped.curve.IsValid)


if __name__ == "__main__":
    unittest.main(verbosity=2)
