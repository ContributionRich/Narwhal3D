"""Minimal Python host-adapter smoke for the required native bearing ABI 2.

Computational, golden (28,190 rows), OURS safety, and direct C ABI tests live in Rust
(`bearing_golden.rs`, `bearing_host_cases.rs`). This suite keeps only Python-side host
boundaries: adapter loading/caching, thread safety, object admission, error presentation,
missing/stale/fault refusal, retired native_pure route absence, and AST hygiene.
"""
import argparse
import ast
import ctypes
import importlib.util
import os
import shutil
import sys
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
MODULE = ROOT / "narwhal3d/bearing.py"
_SUFFIX = ("narwhal_pure_core.dll" if sys.platform == "win32" else
           "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
           "libnarwhal_pure_core.so")


def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


class BearingHostSmoke(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.brg = _load("narwhal_host_smoke_bearing", MODULE)
        cls.native = cls.brg._adapter()
        cls.compat = _load("narwhal_host_smoke_bearing_compat", ROOT / "narwhal3d/native_pure.py")
        cls.tmp = Path(tempfile.mkdtemp(prefix="native_bearing_smoke_"))

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def _reset(self):
        self.native._binding = self.native._signature = self.native._library = self.native._cache = None

    def test_live_wrapper_routing_and_error_presentation(self):
        self.assertEqual(ctypes.sizeof(self.native.BearingReply), 32)
        before = self.native._native_bearing_calls
        self.assertEqual(self.brg.bearing_angle("N30E"), (60.0, None))
        self.assertEqual(self.brg.parse_surveyor("5<N45E"), ((5.0, 45.0), None))
        self.assertEqual(self.brg.bearing_angle("N95E"), (None, "quadrant angle must be in [0, 90]: 95"))
        self.assertEqual(self.brg.bearing_angle("N30"), (None, "not a bearing (need N/S + angle + E/W): 'N30'"))
        self.assertEqual(self.brg.bearing_angle("NabcE"), (None, "not an angle: 'abc'"))
        self.assertEqual(self.brg.parse_surveyor("N30E"),
                         (None, "not a surveyor coordinate (need dist<N/SangE/W): 'N30E'"))
        self.assertEqual(self.brg.bearing_angle("x" * 4097), (None, "bearing input exceeds 4096 characters"))
        self.assertEqual(self.brg.bearing_angle("N" + "9" * 400 + "E"),
                         (None, "bearing number outside finite range"))
        self.assertEqual(self.native._native_bearing_calls - before, 8)

    def test_object_admission(self):
        for obj in (None, 0, [], {}, b"N30E"):
            self.assertEqual(self.native.bearing_angle(obj), (None, "expected a string"))
            self.assertEqual(self.native.parse_surveyor(obj), (None, "expected a string"))
        self.assertEqual(self.brg.bearing_angle(None), (None, "expected a string"))
        self.assertEqual(self.brg.parse_surveyor(b"N30E"), (None, "expected a string"))

    def test_cache_invalidation_lockfree_warm_and_concurrency(self):
        self.native._required_binding()
        lib_path = str(Path(self.native._library._name).resolve())
        here = self.tmp / "pkg_bearing"
        (here / "native").mkdir(parents=True, exist_ok=True)
        shutil.copy2(lib_path, here / "native" / _SUFFIX)
        mod = _load("narwhal_cache_bearing", ROOT / "narwhal3d/native_bearing.py")
        mod.__file__ = str(here / "adapter.py")
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": lib_path}):
            self.assertEqual(mod.bearing_angle("N30E"), (60.0, None))
            os.environ["NARWHAL_PURE_CORE"] = str(self.tmp / "missing-changed.so")
            with self.assertRaisesRegex(RuntimeError, "unavailable"):
                mod.bearing_angle("N30E")
            os.environ.pop("NARWHAL_PURE_CORE")
            self.assertEqual(mod.bearing_angle("N30E"), (60.0, None))
            self.assertIsNone(mod._cache[0])
            os.environ["NARWHAL_PURE_CORE"] = lib_path
            self.assertEqual(mod.bearing_angle("N30E"), (60.0, None))
            class NoLock:
                def __enter__(self): raise AssertionError("hot path acquired lock")
                def __exit__(self, *a): pass
            with patch.object(mod, "Path", side_effect=AssertionError("warm Path")), \
                    patch.object(mod, "_lock", NoLock()):
                self.assertEqual(mod.bearing_angle("N30E"), (60.0, None))
                self.assertEqual(mod.bearing_angle("NbadE"), (None, "not an angle: 'bad'"))
        cold = _load("narwhal_cold_bearing", ROOT / "narwhal3d/native_bearing.py")
        cold.__file__ = str(here / "adapter.py")
        barrier, real_cdll, loads = threading.Barrier(8), ctypes.CDLL, []
        def counted(p):
            loads.append(p)
            return real_cdll(p)
        with patch.object(cold.ctypes, "CDLL", side_effect=counted):
            with ThreadPoolExecutor(max_workers=8) as pool:
                bindings = list(pool.map(lambda _: (barrier.wait(10), cold._required_binding())[1], range(8)))
        self.assertEqual(len(loads), 1)
        self.assertTrue(all(b is bindings[0] for b in bindings))
        old_binding, old_lib = bindings[0], cold._library
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            cold._required_binding()
        self.assertTrue(any(v is old_lib for v in old_binding._objects.values()))
        for length in range(150):
            cold._array_type(length)
        self.assertEqual(cold._array_type.cache_info().maxsize, 128)
        with self.assertRaises(TypeError):
            cold._ERROR_LABELS[12345] = "mutated"

    def test_missing_stale_and_fault_injection_never_replay(self):
        inputs = ((self.brg.bearing_angle, "n30e"), (self.brg.bearing_angle, "N95E"),
                  (self.brg.parse_surveyor, "5<N45E"), (self.brg.parse_surveyor, "5<N95E"))
        before = self.native._native_bearing_calls
        self._reset()
        try:
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(self.tmp / "absent.so")}):
                for fn, text in inputs:
                    with self.assertRaisesRegex(RuntimeError, "replayed"):
                        fn(text)
        finally:
            self._reset()
        class Fn:
            def __init__(self, v): self.v = v
            def __call__(self): return self.v
        class Fake:
            def __init__(self, c, b):
                self.narwhal_pure_core_abi_version = Fn(c)
                self.narwhal_pure_core_bearing_abi2 = Fn(b)
        try:
            for lib in (object(), Fake(0, 2), Fake(1, 1), Fake(1, 2)):
                with patch.object(self.native.ctypes, "CDLL", return_value=lib):
                    self._reset()
                    with self.assertRaisesRegex(RuntimeError, "replayed"):
                        self.brg.bearing_angle("N30E")
        finally:
            self._reset()
        def bad(field, val):
            def call(src, length, mode, uni, out, size):
                r = ctypes.cast(out, ctypes.POINTER(self.native.BearingReply)).contents
                r.code = 0
                setattr(r, field, val)
                return 0
            return call
        faults = (lambda *a: 2, lambda *a: None, lambda *a: (_ for _ in ()).throw(OSError("boom")),
                  bad("code", 99), bad("value", float("nan")), bad("value", float("inf")),
                  bad("value", 360.0), bad("reserved", 1), bad("end", 4097), bad("start", 1))
        for binding in faults:
            with patch.object(self.native, "_required_binding", return_value=binding):
                with self.assertRaisesRegex(RuntimeError, "replayed"):
                    self.brg.bearing_angle("N30E")
        self.assertEqual(self.native._native_bearing_calls, before)

    def test_retired_legacy_route_absent_and_no_python_regex(self):
        for name in ("_native_bearing_angle", "_native_parse_surveyor", "_bearing_binding"):
            self.assertFalse(hasattr(self.compat, name), name)
        for rel in ("narwhal3d/native_bearing.py", "narwhal3d/bearing.py"):
            tree = ast.parse((ROOT / rel).read_text(encoding="utf-8"))
            for node in ast.walk(tree):
                if isinstance(node, ast.Import):
                    self.assertNotIn("re", [n.name for n in node.names])
                elif isinstance(node, ast.ImportFrom):
                    self.assertNotEqual(node.module, "re")
        self.assertFalse((ROOT / "spike/bearing_reference.py").exists())


def main():
    global MODULE
    parser = argparse.ArgumentParser()
    parser.add_argument("--module", type=Path, default=MODULE)
    args, rest = parser.parse_known_args()
    MODULE = args.module.resolve()
    unittest.main(argv=[__file__] + rest, verbosity=2)


if __name__ == "__main__":
    main()
