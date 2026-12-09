#!/usr/bin/env python3
"""Host-adapter and cmdbar consumer smoke for native command search.

Computational, fixture, ABI, and 3000+3000 seeded differential qualification
live in ``native/pure_core/tests/command_search_host_cases.rs`` and
``native/pure_core/src/command_search_tests_02.rs``. This suite keeps only
Python-host checks: real-library loading, limit mirroring, pre-allocation
admission, ctypes reply refusal, pack-cache/weakref retention, single-pass
iterable consumption, and ``narwhal3d/cmdbar.py`` consumer routing smoke.
"""
import argparse
import gc
import importlib.util
import os
from pathlib import Path
import re
import sys
import types
import unittest
from unittest.mock import patch
import weakref

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "narwhal_search02_adapter_app"
RUST_SOURCE = ROOT / "native" / "pure_core" / "src" / "command_search.rs"
MIB16 = 16 * 1024 * 1024
LIB_NAME = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")


def _locate_lib(explicit=None):
    for cand in (
        explicit or "",
        os.environ.get("NARWHAL_PURE_CORE", ""),
        str(ROOT / "narwhal3d" / "native" / LIB_NAME),
        str(ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / LIB_NAME),
        str(ROOT / "native" / "pure_core" / "target" / "release" / LIB_NAME),
    ):
        if cand and os.path.isfile(cand):
            return str(Path(cand).resolve())
    raise SystemExit("pure-core library is not staged or built")


def _load_package():
    package = types.ModuleType(PACKAGE)
    package.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules[PACKAGE] = package
    loaded = {}
    for name in ("native_command_search", "cmdbar"):
        spec = importlib.util.spec_from_file_location(
            PACKAGE + "." + name, ROOT / "narwhal3d" / (name + ".py"))
        module = importlib.util.module_from_spec(spec)
        sys.modules[module.__name__] = module
        setattr(package, name, module)
        spec.loader.exec_module(module)
        loaded[name] = module
    return loaded["native_command_search"], loaded["cmdbar"]


LIB_PATH = None
native = None
cmdbar = None


class FakeCall:
    def __init__(self):
        self.calls = 0

    def __call__(self, *args):
        self.calls += 1
        return 0


class SpyCall:
    def __init__(self, with_usage=False):
        self.seen = []
        self.with_usage = with_usage

    def __call__(self, *args):
        if self.with_usage:
            self.seen.append((bytes(args[2]), list(args[4]), list(args[5])))
        else:
            self.seen.append((bytes(args[2]), list(args[4])))
        return 0


class Name(str):
    """str subclass so tests can weak-reference individual names."""


def _rust_constant(name):
    text = RUST_SOURCE.read_text(encoding="utf-8")
    match = re.search(name + r": usize = ([^;]+);", text)
    if match is None:
        raise AssertionError(f"{name} not found in command_search.rs")
    return eval(match.group(1).replace("_", ""), {})


def _reply(kind, code=0, indices=(), exact=0, used=0, raise_with=None):
    def fake(*args):
        if raise_with is not None:
            raise raise_with
        slot_arg = 6 if kind == "prefix" else 7
        for i, val in enumerate(indices):
            args[slot_arg][i] = val
        if kind == "prefix":
            args[8]._obj.value = used
        else:
            args[9]._obj.value = exact
            args[10]._obj.value = used
        return code
    return fake


class RealLibraryAndConsumerSmoke(unittest.TestCase):
    def setUp(self):
        native._reset_for_tests()
        self.table = ["Line", "line", "LinearDimension", "Limit", "Cylinder"] + [
            f"Command{i:04d}" for i in range(130)
        ]

    def _pure(self, fn, *args):
        with patch.object(native, "prefix_matches", return_value=None), \
                patch.object(native, "fuzzy_matches", return_value=None):
            return fn(*args)

    def test_real_library_loads_and_routes_cmdbar_consumers(self):
        self.assertEqual(native.prefix_matches("Li", self.table, force=True),
                         ["Limit", "Line", "LinearDimension", "line"])
        self.assertIsNotNone(native._prefix_binding())
        self.assertEqual(native._signature, LIB_PATH)

        before_p, before_f = native._native_prefix_calls, native._native_fuzzy_calls
        routed = cmdbar.match_commands("Li", self.table)
        self.assertEqual(native._native_prefix_calls, before_p + 1)
        self.assertEqual(routed, self._pure(cmdbar.match_commands, "Li", self.table))

        fuzzy_got = cmdbar.fuzzy_matches("Ln", self.table, {"Line": 3})
        self.assertEqual(native._native_fuzzy_calls, before_f + 1)
        self.assertEqual(fuzzy_got, self._pure(cmdbar.fuzzy_matches, "Ln", self.table, {"Line": 3}))

        rows = cmdbar.completion_lists("Li", self.table)
        self.assertEqual(rows.count(None), 1)
        self.assertEqual(rows[:4], ["Limit", "Line", "LinearDimension", "line"])
        self.assertEqual(cmdbar.autocomplete("Li", self.table), "Limit")

        # Small tables, empty queries, non-ASCII, and >i64 usage stay on Python.
        before = (native._native_prefix_calls, native._native_fuzzy_calls)
        self.assertEqual(cmdbar.match_commands("Li", ["line", "Line", "Limit"]), ["Limit", "Line", "line"])
        self.assertEqual(cmdbar.match_commands("", self.table), [])
        self.assertEqual(cmdbar.fuzzy_matches("", self.table), ([], []))
        self.assertEqual(cmdbar.match_commands("\u00e9", self.table + ["\u00e9clair"]), ["\u00e9clair"])
        self.assertEqual((native._native_prefix_calls, native._native_fuzzy_calls), before)
        self.assertEqual(cmdbar.fuzzy_matches("ab", self.table, {self.table[0]: 2 ** 63}),
                         self._pure(cmdbar.fuzzy_matches, "ab", self.table, {self.table[0]: 2 ** 63}))
        self.assertEqual(native._native_fuzzy_calls, before[1])

        # Divider and autocomplete rules.
        self.assertEqual(cmdbar.completion_lists("ab", ["xab", "abc"]), ["abc", None, "xab"])
        self.assertNotIn(None, cmdbar.completion_lists("ab", ["abc", "abd"]))
        self.assertIsNone(cmdbar.autocomplete("pon", ["Point", "xpon"]))
        self.assertEqual(cmdbar.autocomplete("po", ["Point", "xpo"]), "Point")

    def test_missing_or_stale_library_falls_back_cleanly(self):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "/nonexistent/search.so"}):
            native._reset_for_tests()
            self.assertIsNone(native._prefix_binding())
            self.assertIsNone(native._fuzzy_binding_for_library())
            self.assertIsNone(native.prefix_matches("Li", self.table, force=True))
            self.assertIsNone(native.fuzzy_matches("Li", self.table, force=True))
        native._reset_for_tests()


class AdapterAdmissionAndReplyTests(unittest.TestCase):
    def setUp(self):
        native._reset_for_tests()

    def test_python_limits_equal_rust_and_enforce_pre_allocation_bounds(self):
        self.assertEqual(native._MAX_QUERY_BYTES, _rust_constant("MAX_QUERY_BYTES"))
        self.assertEqual(native._MAX_NAMES, _rust_constant("MAX_NAMES"))
        self.assertEqual(native._MAX_CONCAT_BYTES, _rust_constant("MAX_CONCAT_BYTES"))

        fake_p, fake_f = FakeCall(), FakeCall()
        with patch.object(native, "_prefix_binding", return_value=fake_p):
            self.assertEqual(native.prefix_matches("a" * native._MAX_QUERY_BYTES, ["b"], force=True), [])
            self.assertIsNone(native.prefix_matches("a" * (native._MAX_QUERY_BYTES + 1), ["b"], force=True))
            self.assertEqual(native.prefix_matches("a", ["x"] * native._MAX_NAMES, force=True), [])
            with patch.object(native, "_pack", side_effect=AssertionError("packed before admission")):
                self.assertIsNone(native.prefix_matches("a", ["x"] * (native._MAX_NAMES + 1), force=True))
            self.assertEqual(native.prefix_matches("b", ["a" * MIB16], force=True), [])
            with patch.object(native, "bytearray", create=True, side_effect=AssertionError("alloc")):
                self.assertIsNone(native.prefix_matches("b", ["a" * (MIB16 + 1)], force=True))
            self.assertIsNone(native.prefix_matches("é", ["éclair"], force=True))
            self.assertIsNone(native.prefix_matches("a", ["é"], force=True))
        self.assertEqual(fake_p.calls, 3)

        with patch.object(native, "_prefix_binding", return_value=None), \
                patch.object(native, "_pack", side_effect=AssertionError("packed without library")):
            self.assertIsNone(native.prefix_matches("a", ["a"], force=True))

        with patch.object(native, "_fuzzy_binding_for_library", return_value=fake_f):
            self.assertEqual(native.fuzzy_matches("a" * native._MAX_QUERY_BYTES, ["b"], force=True), ([], []))
            with patch.object(native, "_pack", side_effect=AssertionError("packed before admission")):
                self.assertIsNone(native.fuzzy_matches("a" * (native._MAX_QUERY_BYTES + 1), ["b"], force=True))
                self.assertIsNone(native.fuzzy_matches("a", ["x"] * (native._MAX_NAMES + 1), force=True))
            self.assertIsNone(native.fuzzy_matches("ab", ["xab"], {"xab": 2 ** 63}, force=True))
        self.assertEqual(fake_f.calls, 1)

    def test_reply_refusals_return_none_without_counting(self):
        names = ["Line", "Line", "Limit"]
        with patch.object(native, "_prefix_binding", return_value=_reply("prefix", indices=(2, 0, 1), used=3)):
            before = native._native_prefix_calls
            self.assertEqual(native.prefix_matches("Li", names, force=True), ["Limit", "Line", "Line"])
            self.assertEqual(native._native_prefix_calls, before + 1)

        for bad in (
            _reply("prefix", code=-1, indices=(0,), used=1),
            _reply("prefix", code=-3, used=0),
            _reply("prefix", raise_with=RuntimeError("boom")),
            _reply("prefix", raise_with=OSError("boom")),
            _reply("prefix", indices=(0, 1, 2), used=4),
            _reply("prefix", indices=(0, 0), used=2),
            _reply("prefix", indices=(7,), used=1),
            _reply("prefix", indices=(2 ** 64 - 1,), used=1),
        ):
            before = native._native_prefix_calls
            with patch.object(native, "_prefix_binding", return_value=bad):
                self.assertIsNone(native.prefix_matches("Li", names, force=True))
            self.assertEqual(native._native_prefix_calls, before)

        with patch.object(native, "_fuzzy_binding_for_library", return_value=_reply("fuzzy", indices=(1, 0), exact=1, used=2)):
            before = native._native_fuzzy_calls
            self.assertEqual(native.fuzzy_matches("ab", ["xab", "abc"], None, force=True), (["abc"], ["xab"]))
            self.assertEqual(native._native_fuzzy_calls, before + 1)

        for bad in (
            _reply("fuzzy", code=-2, indices=(1, 0), exact=1, used=2),
            _reply("fuzzy", raise_with=RuntimeError("boom")),
            _reply("fuzzy", indices=(1, 0), exact=2, used=1),
            _reply("fuzzy", indices=(1, 0), exact=0, used=3),
            _reply("fuzzy", indices=(0, 0), exact=1, used=2),
            _reply("fuzzy", indices=(1, 9), exact=1, used=2),
        ):
            before = native._native_fuzzy_calls
            with patch.object(native, "_fuzzy_binding_for_library", return_value=bad):
                self.assertIsNone(native.fuzzy_matches("ab", ["xab", "abc"], None, force=True))
            self.assertEqual(native._native_fuzzy_calls, before)


class CachePackAndIterableTests(unittest.TestCase):
    def setUp(self):
        native._reset_for_tests()

    def test_pack_equivalence_and_cache_invalidation_and_retention(self):
        for names in ([], [""], ["", "a", ""], ["Line", "line"], ["x\x00y"], [Name("Sub")]):
            packed = native._pack(tuple(names))
            self.assertEqual(bytes(packed[1]), b"".join(n.encode("ascii") for n in names))
            self.assertEqual(list(packed[2]), [len(n) for n in names])
        for bad in ([b"bytes"], ["ok", 3], ["é"], [None]):
            self.assertIsNone(native._pack(tuple(bad)))

        spy = SpyCall()
        with patch.object(native, "_prefix_binding", return_value=spy):
            names = ["Line", "Limit"]
            native.prefix_matches("L", names, force=True)
            packed = native._pack_cache["packed"]
            native.prefix_matches("L", list(names), force=True)
            self.assertIs(native._pack_cache["packed"], packed)
            names[0] = "Zed"
            native.prefix_matches("L", names, force=True)
            native.prefix_matches("L", ["Limit", "Zed"], force=True)
            self.assertIsNone(native.prefix_matches("L", ["Lïne"], force=True))
            self.assertEqual(spy.seen[0], (b"LineLimit", [4, 5]))
            self.assertEqual(spy.seen[2], (b"ZedLimit", [3, 5]))
            self.assertEqual(spy.seen[3], (b"LimitZed", [5, 3]))

            refs = []
            for r in range(20):
                batch = [Name(f"Cmd{r:03d}x{i:03d}") for i in range(60)]
                refs.append(weakref.ref(batch[0]))
                native.prefix_matches("C", batch, force=True)
                del batch
            gc.collect()
            self.assertIsNotNone(refs[-1]())
            self.assertEqual([i for i, ref in enumerate(refs[:-1]) if ref() is not None], [])

            kept = native._pack_cache["packed"]
            over = [Name("Lx") for _ in range(native._MAX_NAMES + 1)]
            over_ref = weakref.ref(over[0])
            self.assertIsNone(native.prefix_matches("L", over, force=True))
            del over
            gc.collect()
            self.assertIsNone(over_ref())
            self.assertIs(native._pack_cache["packed"], kept)

        spy_f = SpyCall(with_usage=True)
        with patch.object(native, "_fuzzy_binding_for_library", return_value=spy_f):
            native.fuzzy_matches("ab", ["xab", "yab"], {"yab": 1}, force=True)
            native.fuzzy_matches("ab", ["xab", "yab"], {"xab": 7}, force=True)
        self.assertEqual(spy_f.seen[0][2], [0, 1])
        self.assertEqual(spy_f.seen[1][2], [7, 0])

    def test_generators_consumed_once_on_pure_and_native_routes(self):
        for size, fn_name, patch_attr, expected in (
            (4, "match_commands", None, ["Limit", "Line", "LinearDimension", "line"]),
            (200, "match_commands", "_prefix_binding", []),
            (200, "fuzzy_matches", "_fuzzy_binding_for_library", ([], [])),
        ):
            table = (["Line", "line", "LinearDimension", "Limit"] if size == 4
                     else [f"Command{i:03d}" for i in range(size)])
            seen = []

            def gen(items=table, log=seen):
                for item in items:
                    log.append(item)
                    yield item

            query = "Li" if size == 4 else "zz"
            if patch_attr is None:
                self.assertEqual(getattr(cmdbar, fn_name)(query, gen()), expected)
            else:
                fake = FakeCall()
                with patch.object(native, patch_attr, return_value=fake):
                    self.assertEqual(getattr(cmdbar, fn_name)(query, gen()), expected)
                self.assertEqual(fake.calls, 1)
            self.assertEqual(seen, table)


def main():
    global LIB_PATH, native, cmdbar
    parser = argparse.ArgumentParser()
    parser.add_argument("--library", default=None)
    args = parser.parse_args()
    LIB_PATH = _locate_lib(args.library)
    os.environ["NARWHAL_PURE_CORE"] = LIB_PATH
    native, cmdbar = _load_package()
    suite = unittest.TestSuite([
        unittest.defaultTestLoader.loadTestsFromTestCase(RealLibraryAndConsumerSmoke),
        unittest.defaultTestLoader.loadTestsFromTestCase(AdapterAdmissionAndReplyTests),
        unittest.defaultTestLoader.loadTestsFromTestCase(CachePackAndIterableTests),
    ])
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    raise SystemExit(0 if result.wasSuccessful() else 1)


if __name__ == "__main__":
    main()
