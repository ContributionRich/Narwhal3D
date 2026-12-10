"""Minimal Python host-adapter smoke for the required native calculator ABI 2.

Computational, golden, and ABI tests live in Rust (`calc_golden.rs`, `calc_host_cases.rs`).
This suite keeps only Python-side host boundaries: library loading/caching, thread safety,
object admission, Unicode DB guard, host ERANGE formatting, fault rejection, and AST hygiene.
"""
import ast
import ctypes
import errno
import importlib.util
import os
import shutil
import sys
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
_SUFFIX = ("narwhal_pure_core.dll" if sys.platform == "win32" else
           "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
           "libnarwhal_pure_core.so")


def _locate_lib():
    for candidate in (
        os.environ.get("NARWHAL_PURE_CORE", ""),
        str(ROOT / "native/pure_core/target/x86_64-unknown-linux-gnu/release" / _SUFFIX),
        str(ROOT / "native/pure_core/target/release" / _SUFFIX),
        str(ROOT / "narwhal3d/native" / _SUFFIX),
    ):
        if candidate and os.path.isfile(candidate):
            return candidate
    raise RuntimeError("Required current pure-core library missing; no test-time build")


_LIB = _locate_lib()
os.environ["NARWHAL_PURE_CORE"] = _LIB


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / "narwhal3d" / filename)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


class CalcHostSmoke(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.calc = _load("narwhal_host_smoke_calc", "calc.py")
        cls.native = cls.calc._adapter()
        cls.compat = _load("narwhal_host_smoke_calc_compat", "native_pure.py")
        cls.tmp = Path(tempfile.mkdtemp(prefix="native_calc_smoke_"))

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def _reset(self):
        with self.native._lock:
            self.native._signature = self.native._binding = self.native._library = self.native._cache = None
            self.native._native_calc_calls = 0
        self.compat._reset_for_tests()

    @contextmanager
    def _lib_env(self, path):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(path)}):
            self._reset()
            try:
                yield
            finally:
                self._reset()

    def test_canonical_adapter_forwarding_and_live_smoke(self):
        again = _load("narwhal_host_smoke_calc_again", "calc.py")
        self.assertIs(again._adapter(), self.native)
        self.assertTrue(callable(self.native._required_binding()))
        marker = object()
        with patch.object(self.native, "evaluate", return_value=marker) as fwd:
            for src, unit in [("1+2", "Meters"), ("", []), (None, None)]:
                self.assertIs(self.calc.evaluate(src, unit), marker)
                fwd.assert_called_with(src, unit)
            self.assertEqual(fwd.call_count, 3)
        self._reset()
        self.assertEqual(self.calc.evaluate("1+2*3"), (7.0, None))
        self.assertEqual(self.calc.evaluate("27cm", "Meters"), (0.27, None))
        self.assertEqual(self.calc.evaluate("1/0"), (None, "bad number: '1/0'"))
        self.assertEqual(self.calc.evaluate("pow(1e308,2)"),
                         (None, "pow: %s" % (str((errno.ERANGE, os.strerror(errno.ERANGE))),)))
        self.assertEqual(self.native._native_calc_calls, 4)

    def test_host_admission_no_coercion_and_unicode_guard(self):
        class NoCoercion:
            def __str__(self): raise AssertionError("str coercion")
            def __repr__(self): raise AssertionError("repr coercion")
            def __float__(self): raise AssertionError("float coercion")
        with patch.object(self.native, "_required_binding", side_effect=AssertionError("nonstring")):
            for src in (None, 0, 1.5, [], b"1", NoCoercion()):
                before = self.native._native_calc_calls
                self.assertEqual(self.calc.evaluate(src), (None, "expected a string"))
                self.assertEqual(self.native._native_calc_calls, before)
        self.assertEqual(self.calc.evaluate("1+2*3", NoCoercion()), (7.0, None))
        self.assertEqual(self.calc.evaluate("1mm", NoCoercion()), (None, "unknown unit: 'mm'"))
        self.assertEqual(self.calc.evaluate("16'5\"", NoCoercion()), (None, "expected a model unit string"))
        with patch.object(self.native.unicodedata, "unidata_version", "16.0.0"):
            self.assertEqual(self.calc.evaluate(None), (None, "expected a string"))
            with self.assertRaisesRegex(RuntimeError, "Unicode"):
                self.calc.evaluate("1")

    def test_host_erange_wording_and_immutable_tables(self):
        for wording in ("Result too large", "Numerical result out of range", "custom host wording"):
            with patch("os.strerror", return_value=wording) as mock_err:
                mod = _load("narwhal_erange_calc", "native_calc.py")
            self.assertEqual(mod._MATH_ERRORS[23], str((errno.ERANGE, wording)))
            mock_err.assert_called_once_with(errno.ERANGE)
        for name in ("_FIXED_ERRORS", "_QUOTED_ERRORS", "_MATH_ERRORS"):
            with self.assertRaises(TypeError):
                getattr(self.native, name)[12345] = "mutated"

    def test_cache_invalidation_lockfree_warm_and_concurrency(self):
        mod = _load("narwhal_cache_calc", "native_calc.py")
        here = self.tmp / "pkg_calc"
        (here / "native").mkdir(parents=True, exist_ok=True)
        shutil.copy2(_LIB, here / "native" / _SUFFIX)
        mod.__file__ = str(here / "adapter.py")
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": _LIB}):
            self.assertEqual(mod.evaluate("1+2"), (3.0, None))
            # Env change without reset must invalidate cache.
            os.environ["NARWHAL_PURE_CORE"] = str(self.tmp / "missing-changed.so")
            with self.assertRaisesRegex(RuntimeError, "unavailable"):
                mod.evaluate("1+2")
            os.environ.pop("NARWHAL_PURE_CORE")
            self.assertEqual(mod.evaluate("1+2"), (3.0, None))
            self.assertIsNone(mod._cache[0])
            os.environ["NARWHAL_PURE_CORE"] = _LIB
            self.assertEqual(mod.evaluate("1+2"), (3.0, None))
            # Warm path: no Path construction, no lock acquisition.
            class NoLock:
                def __enter__(self): raise AssertionError("hot path acquired lock")
                def __exit__(self, *a): pass
            with patch.object(mod, "Path", side_effect=AssertionError("warm Path")), \
                    patch.object(mod, "_lock", NoLock()):
                self.assertEqual(mod.evaluate("1+2"), (3.0, None))
                self.assertEqual(mod.evaluate("1/0"), (None, "bad number: '1/0'"))
        # 8 concurrent cold misses load CDLL once; old binding retains CDLL owner.
        cold = _load("narwhal_cold_calc", "native_calc.py")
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
        b1, b2 = cold._buffer("123"), cold._buffer("456")
        b1[0] = ord("9")
        self.assertEqual(list(b2), list(map(ord, "456")))

    def test_missing_stale_and_fault_injection_never_replay(self):
        empty = self.tmp / "empty.so"
        empty.write_bytes(b"")
        for path in (self.tmp / "no_such_lib.so", empty):
            with self._lib_env(path):
                for text in ("1+2*3", "1/0", ""):
                    with self.assertRaises(RuntimeError):
                        self.calc.evaluate(text)
                self.assertEqual(self.native._native_calc_calls, 0)
        class Id:
            def __init__(self, v): self.v = v
            def __call__(self): return self.v
        class Stale:
            narwhal_pure_core_abi_version = Id(1)
            narwhal_pure_core_calc_abi2 = Id(1)
        class Missing:
            narwhal_pure_core_abi_version = Id(1)
        for fake in (Stale(), Missing()):
            with self._lib_env(self.tmp / "stale.so"):
                with patch.object(self.native.ctypes, "CDLL", return_value=fake):
                    with self.assertRaises(RuntimeError):
                        self.calc.evaluate("1+2*3")
                    self.assertEqual(self.native._native_calc_calls, 0)
        def fault(**changes):
            def call(*args):
                out = ctypes.cast(args[-2], ctypes.POINTER(self.native.CalcReply)).contents
                out.code = 0
                for k, v in changes.items():
                    if k != "rc":
                        setattr(out, k, v)
                return changes.get("rc", 0)
            return call
        def broken(*args): raise OSError("injected")
        faults = [lambda *a: 0, broken, fault(rc=1), fault(code=100), fault(reserved=1),
                  fault(value=float("nan")), fault(value=float("inf")), fault(start=2, end=1),
                  fault(end=100), fault(aux=1), fault(code=3, value=1, start=0, end=1),
                  fault(code=5, start=0, end=0), fault(code=14, start=0, end=1, aux=(1 << 16) | 1),
                  fault(code=24), fault(code=28, start=1, end=1)]
        self._reset()
        for binding in faults:
            with patch.object(self.native, "_required_binding", return_value=binding):
                with self.assertRaises(RuntimeError):
                    self.calc.evaluate("1+2*3")
        self.assertEqual(self.native._native_calc_calls, 0)

    def test_retired_legacy_route_absent_and_no_python_engine(self):
        for name in ("_native_calc", "_calc_binding", "_native_calc_calls"):
            self.assertFalse(hasattr(self.compat, name), name)
        for rel in ("narwhal3d/native_calc.py", "narwhal3d/calc.py"):
            tree = ast.parse((ROOT / rel).read_text(encoding="utf-8"))
            imports = {n.names[0].name for n in ast.walk(tree) if isinstance(n, ast.Import)}
            self.assertNotIn("re", imports)
            for node in ast.walk(tree):
                if isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
                    self.assertNotIn(node.func.id, ("eval", "exec", "_tokenize", "_parse_expr"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
