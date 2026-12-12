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
        # Numeric constraint/ortho/describe cases live in
        # native/pure_core/tests/pickconstraint_host_cases.rs and pickconstraint_golden.rs (#786).
        # Retain Python host-state boundary checks: key lapse, coincident tab no-op, apply(None).
        p = pc.PickConstraint()
        plane = cplane.WORLD_FRONT
        p.set_angle("a", (1, 2, 3), plane, 90)
        self.assertFalse(p.active_for("b"))
        self.assertIsNone(p.base)
        self.assertIsNone(p.tab("b", (0, 0, 0), plane, (0, 0, 0)))
        p.set_distance("z", (1, 2, 3), plane, 2)
        self.assertIsNone(p.apply(None))

    def test_parse_typed_tokens_hand_derived(self):
        # Hand-derived token parsing and frozen parity fixture live in
        # native/pure_core/tests/pickconstraint_golden.rs (#786).
        # Retain Python host-coercion checks: non-string model_unit=None and partial plane duck-typing.
        self.assertEqual(native.parse("10", None), ("distance", 10.0))
        partial_plane = types.SimpleNamespace(xaxis=(1.0, 0.0, 0.0), zaxis=(0.0, 0.0, 1.0))
        self.close(pc.size_cursor_radial((0, 0, 0), (1e155, 0, 0), partial_plane, 5.0), (5.0, 0.0, 0.0))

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
                )
                delattr(lib, missing_attr)
                with patch.object(ctypes, "CDLL", return_value=lib):
                    with self.assertRaises(native.PickConstraintCoreUnavailable, msg=missing_attr):
                        native.reload_binding()
        finally:
            if real is not None:
                os.environ["NARWHAL_PURE_CORE"] = real
            self.assertIsNotNone(native.reload_binding())


if __name__ == "__main__":
    unittest.main()
