#!/usr/bin/env python3
"""Host-adapter contract for pickconstraint v1 (CPlane, cache, routing, library loading).

The 1,200-case differential corpus and direct C ABI safety checks now run in
`native/pure_core/tests/pickconstraint_host_cases.rs`.
"""
import ctypes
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

from narwhal3d import native_pickconstraint as native, pickconstraint as pc, ortho, cplane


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

    def test_public_contract(self):
        p = pc.PickConstraint()
        plane = cplane.WORLD_FRONT
        p.set_angle("a", (1, 2, 3), plane, 90)
        self.close(p.set_distance("a", (1, 2, 3), plane, 4), (1, 2, 7))
        self.close(p.apply((-80, 50, -9)), (1, 2, 7))
        self.assertFalse(p.active_for("b"))
        self.assertIsNone(p.base)
        self.assertIsNone(p.tab("b", (0, 0, 0), plane, (0, 0, 0)))
        self.assertEqual(p.tab("b", (0, 0, 0), plane, (3, 0, 4)), "direction")
        self.close(p.apply((8, 0, 1)), (3.36, 0, 4.48))
        self.assertEqual(p.tab("b", (0, 0, 0), plane, (6, 0, 8)), "circle")
        self.close(p.apply((3, 9, 4)), (6, 0, 8))
        self.assertIsNone(p.tab("b", (0, 0, 0), plane, (3, 0, 4)))
        p.set_distance("c", (0, 0, 0), plane, -2)
        self.assertEqual(p.apply((5, 0, 0)), (4, 0, 0))
        self.assertEqual(p.apply((7, 0, 0)), (8, 0, 0))
        self.assertEqual(native.constraint(p, 0, (5, 0, 0)), (4, 0, 0))
        self.assertEqual(native.constraint(p, 0, (7, 0, 0)), (8, 0, 0))
        self.assertEqual(ortho.constrain((2, 3, 5), (3, 10, 99), cplane.WORLD_TOP), (2, 10, 5))
        for x, y in ((1, 1), (1, -1), (-1, 1), (-1, -1)):
            self.assertEqual(ortho.constrain((0, 0, 0), (x, y, 0), cplane.WORLD_TOP), (x, 0, 0))
        p.reset()
        p.tab("circle", (0, 0, 0), cplane.WORLD_TOP, (3, 0, 0))
        p.tab("circle", (0, 0, 0), cplane.WORLD_TOP, (3, 0, 0))
        p.set_distance("circle", (0, 0, 0), cplane.WORLD_TOP, 2)
        self.assertEqual(p.apply((0, 0, 8)), (0, 0, 8))
        p.reset()
        p.set_distance("z", (1, 2, 3), plane, 2)
        self.assertEqual(p.apply((1, 2, 3)), (1, 2, 3))
        self.assertIsNone(p.apply(None))
        self.assertEqual(pc.parse("0"), None)
        self.assertEqual(pc.parse("<90"), ("angle", 90))
        self.assertEqual(pc.parse("-2"), ("distance", -2))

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
        # A protocol-only host plane must retain the complete Python path.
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
        self.close(p.apply((1, 2, 4)), (2/math.sqrt(5), 4/math.sqrt(5), 0))
        # Only the independent normal changes, in place. A signature retaining
        # vector lists, or omitting Z, cannot detect this.
        f.zaxis[:] = [0., 1., 0.]
        self.close(p.apply((1, 2, 4)), (2/math.sqrt(17), 0, 8/math.sqrt(17)))
        # Ortho uses Z both for base height and reconstruction, independently
        # of X/Y; snapshot it and the mutable base too.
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
        self.close(p.apply((1, 2, 3)), tuple(2*x for x in before))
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

    def test_routing_and_cached_library_selection(self):
        p = pc.PickConstraint()
        p.set_distance("k", (0, 0, 0), cplane.WORLD_TOP, 3)
        with patch.object(native, "constraint", side_effect=AssertionError("simple pick must not cross FFI")):
            self.close(p.apply((3, 4, 0)), (1.8, 2.4, 0))
        p.set_angle("k", (0, 0, 0), cplane.WORLD_TOP, 30)
        fn = native.binding()
        class NoEnvironment:
            def get(self, *args):
                raise AssertionError("mouse events must not query the environment")
        with patch.object(native.os, "environ", NoEnvironment()):
            self.assertIs(native.binding(), fn)
            self.close(p.apply((3, 4, 0)), (3 * math.cos(math.pi/6), 1.5, 0))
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

    def test_missing_library_and_symbols(self):
        real = os.environ.get("NARWHAL_PURE_CORE")
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "tmp/no-pick-library")}):
            self.assertIsNone(native.reload_binding())
            self.assertEqual(ortho.constrain((0, 0, 0), (1, 9, 8), cplane.WORLD_TOP), (0, 9, 0))
        for abi, capability in [(2, 1), (1, 2), (1, None), (1, 1)]:
            class Fn:
                def __init__(self, result): self.result = result
                def __call__(self): return self.result
            lib = types.SimpleNamespace(narwhal_pure_core_abi_version=Fn(abi))
            if capability is not None:
                lib.narwhal_pure_core_pickconstraint_v1_capability = Fn(capability)
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "fake-pick-" + str((abi, capability))}), patch.object(ctypes, "CDLL", return_value=lib):
                self.assertIsNone(native.reload_binding())
        for variant in ("missing-event", "missing-event-capability", "wrong-layout"):
            lib = types.SimpleNamespace(
                narwhal_pure_core_abi_version=Fn(1),
                narwhal_pure_core_pickconstraint_v1_capability=Fn(1),
                narwhal_pure_core_pickconstraint_v1=Fn(0),
                narwhal_pure_core_pickconstraint_event_v1=Fn(0),
                narwhal_pure_core_pickconstraint_event_v1_capability=Fn(ctypes.sizeof(native.Event)))
            if variant == "missing-event":
                del lib.narwhal_pure_core_pickconstraint_event_v1
            elif variant == "missing-event-capability":
                del lib.narwhal_pure_core_pickconstraint_event_v1_capability
            else:
                lib.narwhal_pure_core_pickconstraint_event_v1_capability = Fn(8)
            with patch.object(ctypes, "CDLL", return_value=lib):
                self.assertIsNone(native.reload_binding(), variant)
        self.assertIsNotNone(native.reload_binding(), real)
        admitted = ctypes.CDLL(real) if real else None
        if admitted is not None:
            with patch.dict(os.environ):
                os.environ.pop("NARWHAL_PURE_CORE", None)
                with patch.object(ctypes, "CDLL", return_value=admitted) as cdll:
                    self.assertIsNotNone(native.reload_binding())
                    name = native.binding().__name__
                    self.assertEqual(name, "narwhal_pure_core_pickconstraint_v1")
                    self.assertEqual(Path(cdll.call_args.args[0]).parent, ROOT / "narwhal3d/native")
            self.assertIsNotNone(native.reload_binding())


if __name__ == "__main__":
    unittest.main()
