#!/usr/bin/env python3
"""Focused v1 ABI, public behavior, frozen-parity, and fail-closed tests for
native pickconstraint, ortho, typed constraint parsing, and typed_size_cursor.

Set NARWHAL_PURE_CORE to a source-built pure_core library. No private files are
required. The direct C ABI safety checks (no partial output, aliasing/alignment, event
packet) run in `native/pure_core/tests/pickconstraint_host_cases.rs` (#444).
"""
import ast
import ctypes
import itertools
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
sys.modules["narwhal3d"] = pkg

from narwhal3d import native_pickconstraint as native, pickconstraint as pc, ortho, cplane, coords


class NativePickTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if native.binding() is None:
            raise RuntimeError("source-built pure-core with pickconstraint v1 required")

    def close(self, a, b):
        if a is None or b is None:
            self.assertIs(a, b)
        else:
            for x, y in zip(a, b):
                self.assertTrue(math.isclose(x, y, rel_tol=2e-12, abs_tol=2e-10), (a, b))

    def test_retired_python_twins_absent(self):
        for symbol in ("_sub", "_add", "_scale", "_dot", "_unit"):
            self.assertFalse(hasattr(pc, symbol), f"retired symbol {symbol} still present")
        self.assertFalse(hasattr(pc.PickConstraint, "_angle_dir"))
        self.assertFalse(hasattr(native, "UNAVAILABLE"))

    def test_public_contract(self):
        p = pc.PickConstraint()
        plane = cplane.WORLD_FRONT
        p.set_angle("a", (1, 2, 3), plane, 90)
        self.close(p.set_distance("a", (1, 2, 3), plane, 4), (1, 2, 7))
        self.close(p.apply((-80, 50, -9)), (1, 2, 7))
        self.assertEqual(p.describe(), "angle 90, distance 4")
        self.assertFalse(p.active_for("b"))
        self.assertIsNone(p.base)
        self.assertIsNone(p.tab("b", (0, 0, 0), plane, (0, 0, 0)))
        self.assertEqual(p.tab("b", (0, 0, 0), plane, (3, 0, 4)), "direction")
        self.assertEqual(p.describe(), "direction locked")
        self.close(p.apply((8, 0, 1)), (3.36, 0, 4.48))
        self.assertEqual(p.tab("b", (0, 0, 0), plane, (6, 0, 8)), "circle")
        self.assertEqual(p.describe(), "circle locked (r=10)")
        self.close(p.apply((3, 9, 4)), (6, 0, 8))
        self.assertIsNone(p.tab("b", (0, 0, 0), plane, (3, 0, 4)))
        self.assertEqual(p.describe(), "")
        p.set_distance("c", (0, 0, 0), plane, -2)
        self.assertEqual(p.describe(), "increment 2")
        self.assertEqual(p.apply((5, 0, 0)), (4, 0, 0))
        self.assertEqual(p.apply((7, 0, 0)), (8, 0, 0))
        self.assertEqual(native.constraint(p, 0, (5, 0, 0)), (4, 0, 0))
        self.assertEqual(native.constraint(p, 0, (7, 0, 0)), (8, 0, 0))
        self.assertEqual(ortho.constrain((2, 3, 5), (3, 10, 99), cplane.WORLD_TOP), (2, 10, 5))
        for x, y in ((1, 1), (1, -1), (-1, 1), (-1, -1)):
            self.assertEqual(ortho.constrain((0, 0, 0), (x, y, 0), cplane.WORLD_TOP), (x, 0, 0))
        # Configured 45-degree ortho preserves exact 45-degree diagonal.
        self.close(ortho.constrain((0, 0, 0), (1, 1, 0), cplane.WORLD_TOP, 45.0), (1, 1, 0))
        p.reset()
        p.tab("circle", (0, 0, 0), cplane.WORLD_TOP, (3, 0, 0))
        p.tab("circle", (0, 0, 0), cplane.WORLD_TOP, (3, 0, 0))
        p.set_distance("circle", (0, 0, 0), cplane.WORLD_TOP, 2)
        self.assertEqual(p.apply((0, 0, 8)), (0, 0, 8))
        p.reset()
        p.set_distance("z", (1, 2, 3), plane, 2)
        self.assertEqual(p.apply((1, 2, 3)), (1, 2, 3))
        self.assertIsNone(p.apply(None))

    def test_parse_typed_tokens_hand_derived(self):
        coords.set_model_unit("Millimeters")
        self.assertEqual(pc.parse("<45"), ("angle", 45.0))
        self.assertEqual(pc.parse("10"), ("distance", 10.0))
        self.assertIsNone(pc.parse("10<30"))
        self.assertEqual(pc.parse("-5"), ("distance", -5.0))
        self.assertIsNone(pc.parse("0"))
        self.assertIsNone(pc.parse("-0"))
        self.assertIsNone(pc.parse("1,2"))
        self.assertIsNone(pc.parse("@5,5"))
        self.assertIsNone(pc.parse("Radius"))
        self.assertIsNone(pc.parse(""))
        kind, val = pc.parse("27cm")
        self.assertEqual(kind, "distance")
        self.assertAlmostEqual(val, 270.0, places=12)
        kind, val = pc.parse("10*sin(30d)")
        self.assertEqual(kind, "distance")
        self.assertAlmostEqual(val, 5.0, places=12)
        self.assertEqual(pc.parse("<"), ("error", "no angle given"))
        self.assertEqual(pc.parse("<abc"), ("error", "'abc' is not an angle"))
        self.assertEqual(native.parse("10", None), ("distance", 10.0))
        c = pc.PickConstraint()
        c.set_angle("neg0", (0, 0, 0), cplane.WORLD_TOP, -0.0)
        self.assertEqual(c.describe(), "angle -0")
        partial_plane = types.SimpleNamespace(xaxis=(1.0, 0.0, 0.0), zaxis=(0.0, 0.0, 1.0))
        self.close(pc.size_cursor_radial((0, 0, 0), (1e155, 0, 0), partial_plane, 5.0), (5.0, 0.0, 0.0))

    def test_frozen_parity_fixture(self):
        fixture = ROOT / "native/pure_core/tests/fixtures/pickconstraint_ui_parity.txt"
        self.assertTrue(fixture.exists())
        counts = {"PARSE": 0, "ORTHO": 0, "ORTHO_EFF": 0, "DESCRIBE": 0,
                  "SIZE_AXIS": 0, "SIZE_RADIAL": 0}
        try:
            for line in fixture.read_text(encoding="utf-8").splitlines():
                if not line or line.startswith("#"):
                    continue
                cols = line.split("|")
                tag = cols[0]
                counts[tag] += 1
                if tag == "PARSE":
                    coords.set_model_unit(cols[2])
                    actual = pc.parse(cols[1])
                    if cols[3] == "none":
                        self.assertIsNone(actual, line)
                    elif cols[3] == "error":
                        self.assertEqual(actual, ("error", cols[4]), line)
                    else:
                        self.assertEqual(actual[0], cols[3], line)
                        self.assertAlmostEqual(actual[1], float(cols[4]), places=12, msg=line)
                elif tag == "ORTHO":
                    o, x, y, z = (tuple(float(v) for v in cols[i].split(",")) for i in range(1, 5))
                    base = tuple(float(v) for v in cols[5].split(","))
                    pt = tuple(float(v) for v in cols[6].split(","))
                    ang = float(cols[7])
                    exp = tuple(float(v) for v in cols[8].split(","))
                    pl = types.SimpleNamespace(origin=o, xaxis=x, yaxis=y, zaxis=z)
                    self.close(ortho.constrain(base, pt, pl, ang), exp)
                elif tag == "ORTHO_EFF":
                    self.assertEqual(ortho.effective(bool(int(cols[1])), bool(int(cols[2]))),
                                     bool(int(cols[3])))
                elif tag == "DESCRIBE":
                    c = pc.PickConstraint()
                    c.angle = float(cols[2]) if int(cols[1]) else None
                    c.distance = float(cols[4]) if int(cols[3]) else None
                    c.incremental = bool(int(cols[5]))
                    c.lock = {0: None, 1: "direction", 2: "circle"}[int(cols[6])]
                    c.lock_radius = float(cols[7]) if int(cols[6]) == 2 else None
                    self.assertEqual(c.describe(), cols[8], line)
                elif tag == "SIZE_AXIS":
                    origin = tuple(float(v) for v in cols[1].split(","))
                    axis = tuple(float(v) for v in cols[2].split(","))
                    val = float(cols[3])
                    exp = tuple(float(v) for v in cols[4].split(","))
                    self.close(pc.size_cursor_axis(origin, axis, val), exp)
                elif tag == "SIZE_RADIAL":
                    base = tuple(float(v) for v in cols[1].split(","))
                    cursor = tuple(float(v) for v in cols[2].split(","))
                    xaxis = tuple(float(v) for v in cols[3].split(","))
                    zaxis = tuple(float(v) for v in cols[4].split(","))
                    val = float(cols[5])
                    exp = tuple(float(v) for v in cols[6].split(","))
                    pl = types.SimpleNamespace(origin=(0, 0, 0), xaxis=xaxis, yaxis=(0, 0, 0), zaxis=zaxis)
                    self.close(pc.size_cursor_radial(base, cursor, pl, val), exp)
        finally:
            coords.set_model_unit("Millimeters")
        self.assertEqual(counts, {"PARSE": 30, "ORTHO": 27, "ORTHO_EFF": 4,
                                  "DESCRIBE": 8, "SIZE_AXIS": 2, "SIZE_RADIAL": 9})

    def test_ui_glue_end_to_end(self):
        names = {"_constraint_prompt", "_cmd_token", "_typed_constraint",
                 "handle_constraint_line", "constrain_pick", "apply_ortho",
                 "pick_consumes_typed", "typed_size_cursor", "constraint_tab",
                 "toggle_grid_snap", "toggle_ortho"}
        source = ROOT / "narwhal3d/ui.py"
        tree = ast.parse(source.read_text(encoding="utf-8"))
        nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
        self.assertEqual({n.name for n in nodes}, names)
        cmd = types.SimpleNamespace(
            steps=[("Start", "POINT"), ("End", "POINT")],
            step_index=1,
            args=[(0.0, 0.0, 0.0)],
            _last_point=lambda: (0.0, 0.0, 0.0),
        )
        logged, fed = [], []
        st = types.SimpleNamespace(
            active_command=cmd, input_buffer="", history=[],
            log=logged.append, feed_line=fed.append,
        )
        ns = {
            "commands": types.SimpleNamespace(POINT="POINT", DISTANCE="DISTANCE",
                                              parse_number=lambda s: float(s)),
            "pickconstraint": pc,
            "ortho": ortho,
            "coords": coords,
            "app_state": st,
            "_pick_constraint": pc.PickConstraint(),
            "_pick_tokens": itertools.count(1),
            "_constraint_cursor": (3.0, 4.0, 0.0),
            "_grid_snap_on": False,
            "_ortho_on": False,
            "_ortho_angle": 90.0,
            "set_grid_snap": lambda v: v,
            "set_ortho": lambda v: v,
            "active_cplane": lambda: cplane.WORLD_TOP,
            "get_cplane": lambda area: cplane.WORLD_TOP,
            "active_pane_area": lambda: None,
            "_snap_base": lambda running: running._last_point(),
            "_command_axis_constraint": lambda running, area: None,
            "_reapply_constraint_preview": lambda running: None,
            "_feed_constrained_point": lambda state, pt: fed.append(pt),
            "redraw_cmdbar": lambda: None,
        }
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), "exec"), ns)

        # Typed constraint preview + pick_consumes_typed
        st.input_buffer = "<45"
        self.assertTrue(ns["pick_consumes_typed"](cmd))
        self.close(ns["constrain_pick"](cmd, (2.0, 0.0, 0.0)), (1.0, 1.0, 0.0))
        st.input_buffer = ""
        self.assertFalse(ns["pick_consumes_typed"](cmd))

        # Submit angle then distance -> places fixed point immediately
        self.assertTrue(ns["handle_constraint_line"]("<90"))
        self.assertTrue(ns["handle_constraint_line"]("5"))
        self.close(fed[-1], (0.0, 5.0, 0.0))

        # Tab direction lock -> circle lock -> release
        ns["_pick_constraint"].reset()
        self.assertEqual(ns["constraint_tab"](), "direction")
        self.assertEqual(ns["constraint_tab"](), "circle")
        self.assertIsNone(ns["constraint_tab"]())

        # typed_size_cursor on DISTANCE step
        dcmd = types.SimpleNamespace(
            steps=[("Center", "POINT"), ("Radius", "DISTANCE")],
            step_index=1,
            _distance_base=lambda: (0.0, 0.0, 0.0),
        )
        st.input_buffer = "5"
        self.close(ns["typed_size_cursor"](dcmd, (3.0, 4.0, 10.0)), (3.0, 4.0, 0.0))

        # Toggle helpers
        self.assertEqual(ns["toggle_grid_snap"](), "Grid Snap on")
        self.assertEqual(ns["toggle_ortho"](), "Ortho on")

    def test_cache_updates_and_protocol_plane(self):
        plane = cplane.CPlane()
        p = pc.PickConstraint()
        p.set_angle("a", (0, 0, 0), plane, 0)
        self.close(p.apply((4, 5, 6)), (4, 0, 0))
        plane.xaxis, plane.yaxis = (0, 0, 1), (1, 0, 0)
        self.close(p.apply((4, 5, 6)), (0, 0, 6))
        p.set_distance("a", (0, 0, 0), plane, 9)
        self.close(p.apply((4, 5, 6)), (0, 0, 9))
        p.set_distance("b", (1, 2, 3), plane, 2)
        self.assertIsNone(p.angle)
        self.close(p.apply((1, 2, 8)), (1, 2, 5))
        # Protocol-only plane runs through native via _frame derivation (no Python fallback).
        protocol = types.SimpleNamespace(from_world=plane.from_world,
                                         to_world=plane.to_world,
                                         vector_to_world=plane.vector_to_world)
        self.close(ortho.constrain((0, 0, 0), (2, 5, 8), protocol), (0, 0, 8))
        p.set_angle("c", (0, 0, 0), protocol, 0)
        self.close(p.apply((2, 5, 8)), (0, 0, 8))

    def test_mutable_frame_normal_and_vectors(self):
        class Frame:
            from_world = cplane.CPlane.from_world
            to_world = cplane.CPlane.to_world
            vector_to_world = cplane.CPlane.vector_to_world
        f = Frame()
        f.origin, f.xaxis, f.yaxis, f.zaxis = [0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]
        p = pc.PickConstraint()
        p.tab("k", (0, 0, 0), f, (3, 0, 0))
        p.tab("k", (0, 0, 0), f, (3, 0, 0))
        p.set_distance("k", (0, 0, 0), f, 2)
        self.close(p.apply((1, 2, 4)), (2 / math.sqrt(5), 4 / math.sqrt(5), 0))
        f.zaxis[:] = [0., 1., 0.]
        self.close(p.apply((1, 2, 4)), (2 / math.sqrt(17), 0, 8 / math.sqrt(17)))
        f.zaxis[:] = [0., 0., 1.]
        base = [2., 3., 5.]
        self.assertEqual(ortho.constrain(base, (4, 11, 99), f), (2, 11, 5))
        f.zaxis[:] = [0., 0., 2.]
        self.assertEqual(ortho.constrain(base, (4, 11, 99), f), (2, 11, 20))
        base[2] = 7.
        self.assertEqual(ortho.constrain(base, (4, 11, 99), f), (2, 11, 28))
        f.origin[2] = 2.
        self.assertEqual(ortho.constrain(base, (4, 11, 99), f), (2, 11, 22))

    def test_fixed_cache_validates_and_invalidates(self):
        p = pc.PickConstraint()
        p.set_angle("k", (0, 0, 0), cplane.WORLD_TOP, 30)
        p.set_distance("k", (0, 0, 0), cplane.WORLD_TOP, 4)
        before = p.apply((1, 2, 3))
        solver = p._native_solver
        with patch.object(solver, "call", side_effect=AssertionError("cached result should not cross FFI")):
            self.assertEqual(p.apply((-90, 2, 3)), before)
            with self.assertRaisesRegex(RuntimeError, "status -2.*no Python replay"):
                p.apply((math.nan, 2, 3))
        p.distance = 8
        self.close(p.apply((1, 2, 3)), tuple(2 * x for x in before))
        p.angle = 90
        self.close(p.apply((1, 2, 3)), (0, 8, 0))
        p.base = (1, 2, 3)
        self.close(p.apply((1, 2, 3)), (1, 10, 3))
        p.reset()
        self.assertIsNone(p._native_solver)

    def test_failure_never_replays(self):
        p = pc.PickConstraint()
        p.set_distance("a", (0, 0, 0), cplane.WORLD_TOP, -3)
        p.set_angle("a", (0, 0, 0), cplane.WORLD_TOP, 31)
        for code in (-7, 1):
            with patch.object(native, "binding", return_value=lambda *args: code):
                with self.assertRaisesRegex(RuntimeError, f"status {code}.*no Python replay"):
                    p.apply((4, 5, 6))

    def test_cached_library_selection(self):
        p = pc.PickConstraint()
        p.set_distance("k", (0, 0, 0), cplane.WORLD_TOP, 3)
        p.set_angle("k", (0, 0, 0), cplane.WORLD_TOP, 30)
        fn = native.binding()

        class NoEnvironment:
            def get(self, *args):
                raise AssertionError("mouse events must not query the environment")

        with patch.object(native.os, "environ", NoEnvironment()):
            self.assertIs(native.binding(), fn)
            self.close(p.apply((3, 4, 0)), (3 * math.cos(math.pi / 6), 1.5, 0))
            self.assertEqual(ortho.constrain((0, 0, 0), (1, 9, 8), cplane.WORLD_TOP), (0, 9, 0))

    def test_nonfinite_native_output_is_not_replayed(self):
        def invalid(op, a, size, out, capacity):
            out[0], out[1], out[2] = math.nan, 0, 0
            return 0
        p = pc.PickConstraint()
        p.set_distance("k", (0, 0, 0), cplane.WORLD_TOP, -3)
        p.set_angle("k", (0, 0, 0), cplane.WORLD_TOP, 30)
        with patch.object(native, "binding", return_value=invalid):
            with self.assertRaisesRegex(RuntimeError, "non-finite output.*no Python replay"):
                p.apply((1, 2, 3))

    def test_missing_library_and_symbols_fail_closed(self):
        real = os.environ.get("NARWHAL_PURE_CORE")
        try:
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "tmp/no-pick-library")}):
                with self.assertRaises(native.PickConstraintCoreUnavailable):
                    native.reload_binding()
                with self.assertRaises(native.PickConstraintCoreUnavailable):
                    ortho.constrain((0, 0, 0), (1, 9, 8), cplane.WORLD_TOP)
                with self.assertRaises(native.PickConstraintCoreUnavailable):
                    pc.parse("<45")

            class Fn:
                def __init__(self, result):
                    self.result = result

                def __call__(self, *args):
                    return self.result

            for abi, capability in [(2, 1), (1, 2), (1, None)]:
                lib = types.SimpleNamespace(narwhal_pure_core_abi_version=Fn(abi))
                if capability is not None:
                    lib.narwhal_pure_core_pickconstraint_v1_capability = Fn(capability)
                with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "fake-pick-" + str((abi, capability))}), \
                        patch.object(ctypes, "CDLL", return_value=lib):
                    with self.assertRaises(native.PickConstraintCoreUnavailable):
                        native.reload_binding()

            for missing_attr in (
                "narwhal_pure_core_pickconstraint_event_v1",
                "narwhal_pure_core_pickconstraint_parse_v1",
                "narwhal_pure_core_pickconstraint_describe_v1",
                "narwhal_pure_core_pickconstraint_size_cursor_v1",
                "narwhal_pure_core_pickconstraint_ortho_effective_v1",
                "narwhal_pure_core_pickconstraint_prompt_policy_v1",
                "narwhal_pure_core_polyline_helpers_v1",
                "narwhal_pure_core_polyline_helpers_v1_capability",
            ):
                lib = types.SimpleNamespace(
                    narwhal_pure_core_abi_version=Fn(1),
                    narwhal_pure_core_pickconstraint_v1_capability=Fn(1),
                    narwhal_pure_core_pickconstraint_v1=Fn(0),
                    narwhal_pure_core_pickconstraint_event_v1=Fn(0),
                    narwhal_pure_core_pickconstraint_event_v1_capability=Fn(ctypes.sizeof(native.Event)),
                    narwhal_pure_core_pickconstraint_parse_v1=Fn(0),
                    narwhal_pure_core_pickconstraint_parse_v1_capability=Fn(ctypes.sizeof(native.PickParseReplyV1)),
                    narwhal_pure_core_pickconstraint_describe_v1=Fn(0),
                    narwhal_pure_core_pickconstraint_describe_v1_capability=Fn(1),
                    narwhal_pure_core_pickconstraint_size_cursor_v1=Fn(0),
                    narwhal_pure_core_pickconstraint_size_cursor_v1_capability=Fn(1),
                    narwhal_pure_core_pickconstraint_ortho_effective_v1=Fn(0),
                    narwhal_pure_core_pickconstraint_prompt_policy_v1=Fn(0),
                    narwhal_pure_core_polyline_helpers_v1=Fn(0),
                    narwhal_pure_core_polyline_helpers_v1_capability=Fn(
                        ctypes.sizeof(native.PolylineHelpersPacketV1)
                    ),
                )
                delattr(lib, missing_attr)
                with patch.object(ctypes, "CDLL", return_value=lib):
                    with self.assertRaises(native.PickConstraintCoreUnavailable, msg=missing_attr):
                        native.reload_binding()
        finally:
            if real is not None:
                os.environ["NARWHAL_PURE_CORE"] = real
            self.assertIsNotNone(native.reload_binding())


class PolylineHelpersHostTests(unittest.TestCase):
    def close(self, a, b):
        for x, y in zip(a, b):
            self.assertTrue(math.isclose(x, y, rel_tol=2e-12, abs_tol=1e-9), (a, b))

    def test_polyline_helpers_preview_and_snap_host_flow(self):
        from narwhal3d import commands, preview

        class _Ctx:
            def __init__(self):
                self.added = []
                self.cplane = cplane.WORLD_TOP

            def add_geometry(self, geom, name):
                self.added.append((geom, name))
                return None, f"{name}_{len(self.added)}"

        ctx = _Ctx()

        # Default Helpers=No: unchanged point and no extra preview tracking lines.
        cmd_off = commands.PolylineCmd()
        cmd_off.begin(ctx)
        self.assertFalse(cmd_off.opt["Helpers"])
        self.assertIn("Helpers=No", cmd_off.prompt)
        cmd_off.feed("w0,0,0", ctx)
        cmd_off.feed("w10,0,0", ctx)
        segs_off = preview.segments(
            "Polyline", cmd_off.args, (14.0, 0.2, 0.0), cplane.WORLD_TOP, cmd=cmd_off
        )
        self.assertEqual(len(segs_off), 1)
        self.close(
            cmd_off.apply_helper_snap((14.0, 0.2, 0.0), cplane.WORLD_TOP, 0.5),
            (14.0, 0.2, 0.0),
        )
        self.assertEqual(len(ctx.added), 0)

        # Enable Helpers=Yes: tangent and perpendicular tracking lines + snapping.
        cmd_on = commands.PolylineCmd()
        cmd_on.begin(ctx)
        msg, done = cmd_on.feed("Helpers", ctx)
        self.assertFalse(done)
        self.assertIn("Helpers=Yes", msg)
        self.assertTrue(cmd_on.opt["Helpers"])
        cmd_on.feed("w0,0,0", ctx)
        cmd_on.feed("w10,0,0", ctx)
        self.assertEqual(len(ctx.added), 0)  # display-only before commit

        # Preview returns chain + tangent tracking line + perpendicular tracking line.
        segs_on = preview.segments(
            "Polyline", cmd_on.args, (14.0, 0.2, 0.0), cplane.WORLD_TOP, cmd=cmd_on
        )
        self.assertEqual(len(segs_on), 3)
        tan_a, tan_b = segs_on[1]
        perp_a, perp_b = segs_on[2]
        self.assertAlmostEqual(tan_a[1], 0.0, places=9)
        self.assertAlmostEqual(tan_b[1], 0.0, places=9)
        self.assertAlmostEqual(perp_a[0], 10.0, places=9)
        self.assertAlmostEqual(perp_b[0], 10.0, places=9)

        # Outside aperture stays unchanged.
        self.close(
            cmd_on.apply_helper_snap((14.0, 1.5, 0.0), cplane.WORLD_TOP, 0.5),
            (14.0, 1.5, 0.0),
        )

        # Tangent snap within aperture -> accepted point equals (14, 0, 0).
        snapped_tan = cmd_on.apply_helper_snap((14.0, 0.2, 0.0), cplane.WORLD_TOP, 0.5)
        self.close(snapped_tan, (14.0, 0.0, 0.0))
        cmd_on.feed(coords.format_world(snapped_tan), ctx)

        # Perpendicular snap within aperture -> accepted point equals (14, 4, 0).
        snapped_perp = cmd_on.apply_helper_snap((14.2, 4.0, 0.0), cplane.WORLD_TOP, 0.5)
        self.close(snapped_perp, (14.0, 4.0, 0.0))
        cmd_on.feed(coords.format_world(snapped_perp), ctx)

        # Also explicitly check (10,4,0)-near-Y perpendicular snap on (0,0,0)->(10,0,0).
        probe = commands.PolylineCmd()
        probe.begin(ctx)
        self.assertTrue(probe.opt["Helpers"])  # session persistence!
        probe.feed("w0,0,0", ctx)
        probe.feed("w10,0,0", ctx)
        self.close(
            probe.apply_helper_snap((10.2, 4.0, 0.0), cplane.WORLD_TOP, 0.5),
            (10.0, 4.0, 0.0),
        )

        # Finish cmd_on and verify exact committed vertices on real rhino3dm PolylineCurve.
        msg, done = cmd_on.feed("", ctx)
        self.assertTrue(done)
        self.assertEqual(len(ctx.added), 1)
        geom = ctx.added[0][0]
        pts = [(geom.Point(i).X, geom.Point(i).Y, geom.Point(i).Z) for i in range(geom.PointCount)]
        self.assertEqual(len(pts), 4)
        self.close(pts[0], (0.0, 0.0, 0.0))
        self.close(pts[1], (10.0, 0.0, 0.0))
        self.close(pts[2], (14.0, 0.0, 0.0))
        self.close(pts[3], (14.0, 4.0, 0.0))

        # Session persistence: toggling back to No persists to next Polyline invocation.
        cmd_next = commands.PolylineCmd()
        cmd_next.begin(ctx)
        self.assertTrue(cmd_next.opt["Helpers"])
        self.assertIn("Helpers=Yes", cmd_next.prompt)
        cmd_next.feed("Helpers=No", ctx)
        cmd_after = commands.PolylineCmd()
        cmd_after.begin(ctx)
        self.assertFalse(cmd_after.opt["Helpers"])
        self.assertIn("Helpers=No", cmd_after.prompt)

    def test_ui_apply_polyline_helpers_and_ortho_priority(self):
        from narwhal3d import commands

        source = ROOT / "narwhal3d/ui.py"
        names = {"apply_polyline_helpers", "apply_ortho"}
        tree = ast.parse(source.read_text(encoding="utf-8"))
        nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
        self.assertEqual({n.name for n in nodes}, names)

        ppu_box = [20.0]
        ns = {
            "ortho": ortho,
            "_ortho_on": True,
            "_ortho_angle": 90.0,
            "_snap_settings": types.SimpleNamespace(radius_px=10.0),
            "_pixels_per_unit": lambda region, rv3d, pt: ppu_box[0],
            "get_cplane": lambda area: cplane.WORLD_TOP,
            "_snap_base": lambda running: running._last_point(),
        }
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), "exec"), ns)
        apply_helpers = ns["apply_polyline_helpers"]
        apply_ortho = ns["apply_ortho"]

        area = object()
        space = types.SimpleNamespace(region_3d=object())
        region = object()
        ctx = types.SimpleNamespace(cplane=cplane.WORLD_TOP)

        cmd = commands.PolylineCmd()
        cmd.begin(ctx)
        cmd.feed("Helpers=Yes", ctx)
        cmd.feed("w0,0,0", ctx)
        cmd.feed("w10,0,0", ctx)

        # Pixel-to-world aperture scaling: radius_px=10 / ppu=20 => 0.5 world units.
        self.close(apply_helpers(cmd, (14.0, 0.2, 0.0), area, space, region), (14.0, 0.0, 0.0))
        self.assertIsNone(apply_helpers(cmd, (14.0, 0.8, 0.0), area, space, region))
        ppu_box[0] = 10.0  # zoom out => world aperture becomes 1.0
        self.close(apply_helpers(cmd, (14.0, 0.8, 0.0), area, space, region), (14.0, 0.0, 0.0))

        # Alt suspension suppresses helper snapping.
        self.assertIsNone(
            apply_helpers(cmd, (14.0, 0.0, 0.0), area, space, region, suspend=True)
        )

        # Angled segment (0,0,0) -> (6,8,0) with Ortho=On / Shift held:
        # cursor already *exact* on tangent line (9,12,0) must still return a hit
        # (non-None) so ui.py does NOT fall through to apply_ortho.
        ppu_box[0] = 20.0
        angled = commands.PolylineCmd()
        angled.begin(ctx)
        angled.feed("w0,0,0", ctx)
        angled.feed("w6,8,0", ctx)
        exact_on_tan = (9.0, 12.0, 0.0)
        helped = apply_helpers(angled, exact_on_tan, area, space, region, suspend=False)
        self.assertIsNotNone(helped)
        self.close(helped, exact_on_tan)
        effective = helped if helped is not None else apply_ortho(angled, exact_on_tan, area, True)
        self.close(effective, exact_on_tan)
        # Confirm Ortho alone would have pulled it off the angled tangent line.
        self.close(apply_ortho(angled, exact_on_tan, area, False), (6.0, 12.0, 0.0))

        # Outside helper aperture on the angled segment falls through to Ortho.
        far_pt = (9.0, 15.0, 0.0)
        self.assertIsNone(apply_helpers(angled, far_pt, area, space, region, suspend=False))
        self.close(apply_ortho(angled, far_pt, area, False), (6.0, 15.0, 0.0))


if __name__ == "__main__":
    unittest.main()
