#!/usr/bin/env python3
"""Host admission, parity, bound, and fault-injection tests for native sel_commands.

Runs without Blender or rhino3dm against the compiled ``narwhal_pure_core``
library (``NARWHAL_PURE_CORE``, ``--library``, packaged ``narwhal3d/native/``,
or local release build).
"""
from __future__ import annotations

import ast
import ctypes
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]


def _lib_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _resolve_library() -> Path:
    if "--library" in sys.argv:
        idx = sys.argv.index("--library")
        return Path(sys.argv[idx + 1]).resolve()
    env = os.environ.get("NARWHAL_PURE_CORE")
    if env:
        return Path(env).expanduser().resolve()
    name = _lib_name()
    candidates = [
        ROOT / "narwhal3d" / "native" / name,
        ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / name,
        ROOT / "native" / "pure_core" / "target" / "release" / name,
    ]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise SystemExit(f"Required native pure_core library not found (checked {candidates})")


def _load_sel_commands():
    spec = importlib.util.spec_from_file_location(
        "sel_commands_under_test", ROOT / "narwhal3d" / "sel_commands.py"
    )
    mod = importlib.util.module_from_spec(spec)
    sys.modules["sel_commands_under_test"] = mod
    spec.loader.exec_module(mod)
    return mod


class SelCommandsNativeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.library_path = _resolve_library()
        cls.prev_env = os.environ.get("NARWHAL_PURE_CORE")
        os.environ["NARWHAL_PURE_CORE"] = str(cls.library_path)
        cls.sel = _load_sel_commands()

    @classmethod
    def tearDownClass(cls):
        if cls.prev_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = cls.prev_env

    def setUp(self):
        self.sel._cache = None
        os.environ["NARWHAL_PURE_CORE"] = str(self.library_path)

    def test_commands_table_and_no_python_fallback_logic(self):
        self.assertEqual(set(self.sel.COMMANDS), {"selall", "selnone", "invert"})
        self.assertIs(self.sel.COMMANDS["selall"], self.sel.sel_all)
        self.assertIs(self.sel.COMMANDS["selnone"], self.sel.sel_none)
        self.assertIs(self.sel.COMMANDS["invert"], self.sel.invert)

        source = (ROOT / "narwhal3d" / "sel_commands.py").read_text(encoding="utf-8")
        tree = ast.parse(source)
        attrs = {n.attr for n in ast.walk(tree) if isinstance(n, ast.Attribute)}
        self.assertNotIn("fromkeys", attrs)

    def test_names_and_sel_all_preserve_order_unicode_and_dedup(self):
        before = self.sel._native_sel_calls
        self.assertEqual(self.sel._names(None), [])
        self.assertEqual(self.sel._names([]), [])
        self.assertEqual(self.sel.sel_all([]), [])
        self.assertEqual(self.sel.sel_all(["", ""]), [""])
        self.assertEqual(self.sel._names((x for x in ["A", "B", "A"])), ["A", "B"])
        self.assertEqual(
            self.sel._names(["Line_01", "曲線α", "Line_01", "", "🎨", "曲線α", "line_01", ""]),
            ["Line_01", "曲線α", "", "🎨", "line_01"],
        )
        self.assertEqual(self.sel._names(["\ud800", "ok", "\ud800"]), ["\ud800", "ok"])
        self.assertEqual(
            self.sel.sel_all(["Z", "A", "Z", "Ωmega"], selected=["Z", "Missing"]),
            ["Z", "A", "Ωmega"],
        )
        self.assertEqual(self.sel._native_sel_calls, before + 8)

    def test_sel_none_clears_via_native_call(self):
        before = self.sel._native_sel_calls
        self.assertEqual(self.sel.sel_none(), [])
        self.assertEqual(self.sel.sel_none(["A", "B"], ["A"]), [])
        self.assertEqual(self.sel._native_sel_calls, before + 2)

    def test_invert_handles_duplicates_deleted_hidden_and_unicode(self):
        before = self.sel._native_sel_calls
        self.assertEqual(self.sel.invert(None, ["A"]), [])
        self.assertEqual(self.sel.invert([], ["A"]), [])
        self.assertEqual(self.sel.invert(["A", "B", "A"], None), ["A", "B"])
        self.assertEqual(self.sel.invert(["A"], []), ["A"])
        # Deleted object and caller-omitted hidden object in `selected` are never re-selected.
        self.assertEqual(
            self.sel.invert(
                ["L1", "曲線", "L1", "L2", "🎨", "l1"],
                ["曲線", "DeletedObj", "HiddenObj", "L2", "DeletedObj"],
            ),
            ["L1", "🎨", "l1"],
        )
        # All visible selected -> empty
        self.assertEqual(self.sel.invert(["A", "B"], (x for x in ["B", "A"])), [])
        # Empty string object name supported
        self.assertEqual(self.sel.invert(["", "A", ""], [""]), ["A"])
        self.assertEqual(self.sel._native_sel_calls, before + 7)

    def test_missing_library_fails_closed_without_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            os.environ["NARWHAL_PURE_CORE"] = str(Path(tmp) / "missing_pure_core.bin")
            self.sel._cache = None
            for fn in (
                lambda: self.sel._names(["A"]),
                lambda: self.sel.sel_all(["A"]),
                lambda: self.sel.sel_none(),
                lambda: self.sel.invert(["A"], ["B"]),
            ):
                with self.assertRaises(RuntimeError):
                    fn()

    def test_admission_bounds_and_type_checks_reject_before_native_call(self):
        self.sel._names(["warmup"])
        before = self.sel._native_sel_calls
        with self.assertRaises(TypeError):
            self.sel._names([123])
        with patch.object(self.sel, "_MAX_NAMES", 2):
            with self.assertRaises(ValueError):
                self.sel._names(["A", "B", "C"])
        with patch.object(self.sel, "_MAX_CONCAT_BYTES", 4):
            with self.assertRaises(ValueError):
                self.sel.invert(["abc", "de"], [])
        self.assertEqual(self.sel._native_sel_calls, before)

    def test_malformed_native_replies_are_rejected(self):
        sig, lib, dedup_fn, invert_fn, none_fn = self.sel._binding()
        before = self.sel._native_sel_calls

        def bad_rc(*_args):
            return -2

        def bad_count(_c, _cl, _l, count, _out, _cap, out_count):
            ctypes.cast(out_count, ctypes.POINTER(ctypes.c_uint64))[0] = count + 1
            return 0

        def bad_index(_c, _cl, _l, count, out, _cap, out_count):
            ctypes.cast(out, ctypes.POINTER(ctypes.c_uint64))[0] = count
            ctypes.cast(out_count, ctypes.POINTER(ctypes.c_uint64))[0] = 1
            return 0

        def bad_none(out_count):
            ctypes.cast(out_count, ctypes.POINTER(ctypes.c_uint64))[0] = 1
            return 0

        with patch.object(self.sel, "_cache", (sig, lib, bad_rc, invert_fn, none_fn)):
            with self.assertRaises(RuntimeError):
                self.sel._names(["A"])
        with patch.object(self.sel, "_cache", (sig, lib, bad_count, invert_fn, none_fn)):
            with self.assertRaises(RuntimeError):
                self.sel._names(["A"])
        with patch.object(self.sel, "_cache", (sig, lib, bad_index, invert_fn, none_fn)):
            with self.assertRaises(RuntimeError):
                self.sel._names(["A"])
        with patch.object(self.sel, "_cache", (sig, lib, dedup_fn, bad_rc, none_fn)):
            with self.assertRaises(RuntimeError):
                self.sel.invert(["A"], ["B"])
        with patch.object(self.sel, "_cache", (sig, lib, dedup_fn, invert_fn, bad_none)):
            with self.assertRaises(RuntimeError):
                self.sel.sel_none()
        self.assertEqual(self.sel._native_sel_calls, before)


if __name__ == "__main__":
    # Strip optional --library <path> before unittest parses argv.
    argv = [sys.argv[0]]
    skip_next = False
    for arg in sys.argv[1:]:
        if skip_next:
            skip_next = False
            continue
        if arg == "--library":
            skip_next = True
            continue
        argv.append(arg)
    unittest.main(argv=argv, verbosity=2)
