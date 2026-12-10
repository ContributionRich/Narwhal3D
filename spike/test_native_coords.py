"""Minimal Python host-adapter smoke for the required native coordinates ABI 1.

Computational, golden, split, message, and ABI tests live in Rust (`coords_golden.rs`,
`coords_message_golden.rs`, `coords_host_cases.rs`). This suite keeps only Python-side host
boundaries: adapter loading/caching, package-relative resolution, CPlane resolve & lossless
format_world, split_top_level stitching/faults, model-unit state, host ERANGE formatting,
fault/nested-padding validation, and AST hygiene.
"""
import argparse
import ast
import ctypes
import errno
import importlib.util
import math
import os
import sys
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import ModuleType
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
MODULE = ROOT / "narwhal3d/coords.py"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


class NativeCoordinates(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.coords = load("narwhal_native_test_coords", MODULE)
        cls.cplane = load("narwhal_native_test_cplane", ROOT / "narwhal3d/cplane.py")
        cls.native = cls.coords._adapter()
        cls.coords.set_model_unit("Millimeters")

    def assertNativeCalls(self, before, count):
        self.assertEqual(self.native._native_coords_calls - before, count)

    def test_imports_without_bpy_and_canonical_adapter(self):
        self.assertNotIn("bpy", sys.modules)
        self.assertTrue(callable(self.native._required_binding()))
        self.assertIs(self.coords._adapter(), self.native)
        self.assertIs(load("narwhal_second_coords", MODULE)._adapter(), self.native)
        self.assertIs(sys.modules["narwhal3d_native_coords"], self.native)
        package = ModuleType("_rust13_coords_package")
        package.__path__ = []
        package.native_coords = self.native
        with patch.dict(sys.modules, {"_rust13_coords_package": package}):
            spec = importlib.util.spec_from_file_location("_rust13_coords_package.coords", MODULE)
            mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(mod)
            self.assertIs(mod._adapter(), self.native)

    def test_live_forwarding_binding_cache_and_erange_wording(self):
        marker = object()
        for name, args, want in (
            ("parse", ("1,2",), ("1,2", "Millimeters")),
            ("parse_scalar", ("1",), ("1", "Millimeters")),
            ("parse_angle", ("30",), ("30",)),
            ("split_top_level", ("a,b", ","), ("a,b", ",")),
        ):
            with patch.object(self.native, name, return_value=marker) as fwd:
                self.assertIs(getattr(self.coords, name)(*args), marker)
                fwd.assert_called_once_with(*want)
        # 8 concurrent cold misses load CDLL once; warm path acquires no lock/Path.
        self.native._required_binding()
        cdll = ctypes.CDLL
        with patch.object(self.native, "_binding", None), patch.object(self.native, "_cache", None), \
                patch.object(self.native, "_signature", None), patch.object(self.native, "_library", None), \
                patch.object(self.native.ctypes, "CDLL", wraps=cdll) as loader:
            barrier = threading.Barrier(8)
            with ThreadPoolExecutor(max_workers=8) as pool:
                outcomes = list(pool.map(lambda _: (barrier.wait(10), self.coords.parse("1,2"))[1], range(8)))
            self.assertTrue(all(r == ((1.0, 2.0, 0.0), False, False, None) for r in outcomes))
            self.assertEqual(loader.call_count, 1)
            record = self.native._cache
            with patch.object(self.native, "Path", side_effect=AssertionError("warm Path")), \
                    patch.object(self.native, "_lock", None):
                self.assertIs(self.native._required_binding(), record[1])
        self.assertLessEqual(self.native._array_type.cache_info().maxsize, 128)
        for wording in ("Result too large", "Numerical result out of range", "custom host wording"):
            with patch("os.strerror", return_value=wording) as mock_err:
                mod = load("narwhal_erange_coords", ROOT / "narwhal3d/native_coords.py")
            self.assertEqual(mod._MATH_ERRORS[23], str((errno.ERANGE, wording)))
            mock_err.assert_called_once_with(errno.ERANGE)

    def test_host_model_unit_state_and_nonstring_admission(self):
        for unit, expected in (("Inches", "Inches"), (None, "Millimeters"), (0, "Millimeters"),
                               (1, 1), ([], "Millimeters")):
            self.coords.set_model_unit(unit)
            self.assertEqual(self.coords.MODEL_UNIT, expected)
            self.assertEqual(self.coords.parse_scalar("2"), (2.0, None))
        self.coords.set_model_unit("Millimeters")
        for mode in range(3):
            for falsy in (None, False, 0, [], {}):
                self.assertEqual(self.native._parse(falsy, "Millimeters", mode),
                                 self.native._parse("", "Millimeters", mode))
        self.assertEqual(self.coords.parse_scalar(b"1"), (1.0, None))
        self.assertEqual(self.coords.parse_scalar(bytearray(b"1")), (1.0, None))
        self.assertIsNone(self.coords.parse_scalar(b"1cm")[0])
        with self.assertRaises(AttributeError):
            self.coords.parse(1)

    def test_split_top_level_host_stitching_and_faults(self):
        before = self.native._native_coords_calls
        self.assertEqual(self.coords.split_top_level("10*sin(1,2),pow(2,3)", ","),
                         ["10*sin(1,2)", "pow(2,3)"])
        self.assertNativeCalls(before, 1)
        with self.assertRaisesRegex(ValueError, "4096"):
            self.coords.split_top_level("a" * 4097)
        with self.assertRaisesRegex(TypeError, "expects a string"):
            self.coords.split_top_level(None)
        class Fault:
            def __init__(self, mode): self.mode = mode
            def split(self, source, length, sep, kind, spans, capacity, count):
                n = ctypes.cast(count, ctypes.POINTER(ctypes.c_uint32))
                if self.mode == "status": return 1
                n[0] = 1 if self.mode != "count" else 0
                if spans is not None:
                    spans[0] = 1 if self.mode == "span" else 0
                    spans[1] = length - 1 if self.mode == "incomplete" else length
                return 0
        before = self.native._native_coords_calls
        for mode in ("status", "count", "span", "incomplete"):
            with patch.object(self.native, "_required_binding", return_value=Fault(mode)):
                with self.assertRaisesRegex(RuntimeError, "Rust coordinate split"):
                    self.coords.split_top_level("1,2")
        self.assertNativeCalls(before, 0)

    def test_host_cplane_resolution_callbacks_and_lossless_format_world(self):
        # Viewport CPlane transforms: Front 1,2 -> (1,0,2), Right 1,2 -> (0,1,2), elevated, relative.
        self.assertEqual(self.coords.resolve("1,2", self.cplane.WORLD_FRONT), ((1.0, 0.0, 2.0), None))
        self.assertEqual(self.coords.resolve("1,2", self.cplane.WORLD_RIGHT), ((0.0, 1.0, 2.0), None))
        self.assertEqual(self.coords.resolve("0", self.cplane.WORLD_TOP.elevated(7)), ((0.0, 0.0, 7.0), None))
        self.assertEqual(self.coords.resolve("w0", self.cplane.WORLD_TOP.elevated(7)), ((0.0, 0.0, 0.0), None))
        self.assertEqual(self.coords.resolve("r0,5", self.cplane.WORLD_FRONT, (0, 0, 0)), ((0.0, 0.0, 5.0), None))
        self.assertEqual(self.coords.resolve("rw0,5", self.cplane.WORLD_FRONT, (0, 0, 0)), ((0.0, 5.0, 0.0), None))
        p, err = self.coords.resolve("r1,2", self.cplane.WORLD_TOP, last_point=None)
        self.assertIsNone(p)
        self.assertIn("previous point", err)
        # Custom plane callback dispatch (to_world vs vector_to_world).
        class Plane:
            def to_world(self, u, v, w): return (u + 10, -w + 20, v + 30)
            def vector_to_world(self, u, v, w): return (u, -w, v)
        for src, last, cb in (("1,2", None, "to_world"), ("r1,2", (4, 5, 6), "vector_to_world"),
                              ("rw1,2", (4, 5, 6), None), ("r1,2", None, None)):
            plane = Plane()
            with patch.object(plane, "to_world", wraps=plane.to_world) as pt_cb, \
                    patch.object(plane, "vector_to_world", wraps=plane.vector_to_world) as vec_cb:
                self.coords.resolve(src, plane, last)
                self.assertEqual(pt_cb.call_count, int(cb == "to_world"))
                self.assertEqual(vec_cb.call_count, int(cb == "vector_to_world"))
        # Lossless format_world round-trip across every named CPlane + rotated custom CPlane.
        a = math.radians(37.0)
        rotated = self.cplane.CPlane((1.0, 2.0, 3.0), (math.cos(a), math.sin(a), 0.0),
                                     (-math.sin(a), math.cos(a), 0.0))
        hard = (1.0 / 3.0, math.pi, -1e-200)
        for plane in (*self.cplane.WORLD_CPLANES.values(), rotated):
            text = self.coords.format_world(hard)
            self.assertTrue(text.startswith("w"))
            self.assertEqual(self.coords.resolve(text, plane), (hard, None))
        self.assertEqual(self.coords.format_world((1 / 3, 2, 3), precision=3), "w0.333,2.000,3.000")

    def _assert_required_failures(self, message):
        before = self.native._native_coords_calls
        for name, text in (("parse", "1,2"), ("parse", "5"), ("parse_scalar", "1"), ("parse_angle", "30")):
            with self.assertRaisesRegex(RuntimeError, message):
                getattr(self.coords, name)(text)
        self.assertNativeCalls(before, 0)

    def test_missing_stale_faults_and_unused_nested_payload_bytes(self):
        with tempfile.TemporaryDirectory(prefix="coords-missing-") as temp:
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(Path(temp) / "absent.so")}):
                self._assert_required_failures("unavailable")
        class Id:
            def __init__(self, v): self.v = v
            def __call__(self): return self.v
        class Old:
            narwhal_pure_core_abi_version = Id(1)
        class Stale:
            narwhal_pure_core_abi_version = Id(1)
            narwhal_pure_core_coords_owned_abi1 = Id(9)
        for lib, msg in ((Old(), "unavailable"), (Stale(), "Stale")):
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "/fake/old-coords.so"}):
                with patch.object(self.native.ctypes, "CDLL", return_value=lib):
                    self._assert_required_failures(msg)
        for binding, msg in ((lambda *a: 0, "Invalid Rust coordinate reply"),
                             (lambda *a: (_ for _ in ()).throw(OSError("broke")), "call failed")):
            with patch.object(self.native, "_required_binding", return_value=binding):
                self._assert_required_failures(msg)
        # Every unused nested payload byte on success must be zero.
        def corrupted(offset):
            def call(*args):
                out = ctypes.cast(args[-2], ctypes.POINTER(self.native.CoordsReply)).contents
                out.code = 0
                out.values[0] = 1.0
                ctypes.memmove(ctypes.addressof(out) + offset, b"\x01", 1)
                return 0
            return call
        before = self.native._native_coords_calls
        for offset in range(self.native.CoordsReply.calc.offset, ctypes.sizeof(self.native.CoordsReply)):
            with patch.object(self.native, "_required_binding", return_value=corrupted(offset)):
                with self.assertRaisesRegex(RuntimeError, "Invalid Rust coordinate reply"):
                    self.coords.parse("1,0")
        self.assertNativeCalls(before, 0)

    def test_no_python_engine_in_public_coords(self):
        for path in (ROOT / "narwhal3d/native_coords.py", MODULE):
            tree = ast.parse(path.read_text(encoding="utf-8"))
            for node in ast.walk(tree):
                if isinstance(node, (ast.Import, ast.ImportFrom)):
                    self.assertNotIn(getattr(node, "module", ""), ("re", "calc", "bearing"))
                    if isinstance(node, ast.Import):
                        self.assertNotIn("re", [n.name for n in node.names])
                if isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
                    self.assertNotIn(node.func.id, ("eval", "exec", "_number", "_parse_polar"))


def main():
    global MODULE
    parser = argparse.ArgumentParser()
    parser.add_argument("--module", type=Path)
    parser.add_argument("--library", type=Path, default=os.environ.get("NARWHAL_PURE_CORE"))
    args, rest = parser.parse_known_args()
    if args.module:
        MODULE = args.module.resolve()
    if args.library:
        os.environ["NARWHAL_PURE_CORE"] = str(args.library.resolve())
    unittest.main(argv=[__file__] + rest, verbosity=2)


if __name__ == "__main__":
    main()
