#!/usr/bin/env python3
"""Host boundary checks for the required Rust-backed ``narwhal3d.divide`` adapter.

Detailed geometric/golden and FFI soundness tests live in
``native/pure_core/src/divide.rs`` and ``native/pure_core/tests/divide_golden.rs``.
This suite verifies Python marshaling, refusal message classes, and fail-closed
native-library errors without requiring ``rhino3dm``.
"""
from __future__ import annotations

import importlib.util
import math
import os
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]


def _load_divide():
    path = ROOT / "narwhal3d" / "divide.py"
    spec = importlib.util.spec_from_file_location("narwhal3d_divide_standalone", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


divide = _load_divide()


class DivideNativeAdapterTests(unittest.TestCase):
    def setUp(self):
        self._orig_env = os.environ.get("NARWHAL_PURE_CORE")
        divide._reset_for_tests()

    def tearDown(self):
        if self._orig_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = self._orig_env
        divide._reset_for_tests()

    def test_count_length_chord_and_tail_unmarked(self):
        line = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)]
        self.assertEqual(divide.by_count(line, 1), [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)])
        self.assertEqual(
            divide.by_count(line, 4),
            [(0.0, 0.0, 0.0), (2.5, 0.0, 0.0), (5.0, 0.0, 0.0), (7.5, 0.0, 0.0), (10.0, 0.0, 0.0)],
        )
        # Short tail (1.0 < 3.0) is left unmarked.
        expected_tail = [(0.0, 0.0, 0.0), (3.0, 0.0, 0.0), (6.0, 0.0, 0.0), (9.0, 0.0, 0.0)]
        self.assertEqual(divide.by_length(line, 3.0), expected_tail)
        self.assertEqual(divide.by_chord(line, 3.0), expected_tail)
        self.assertGreaterEqual(divide._native_calls, 4)

    def test_quarter_circle_length_and_chord_differ(self):
        r = 10.0
        arc = [(r * math.cos(math.pi * i / 512), r * math.sin(math.pi * i / 512), 0.0)
               for i in range(257)]
        by_len = divide.by_length(arc, 5.0)
        by_chd = divide.by_chord(arc, 5.0)
        self.assertEqual(len(by_len), 4)
        self.assertEqual(len(by_chd), 4)
        self.assertGreater(math.dist(by_len[1], by_chd[1]), 0.05)

    def test_refusal_message_classes(self):
        line = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)]
        zero = [(1.0, 2.0, 3.0), (1.0, 2.0, 3.0)]
        square = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0),
                  (0.0, 10.0, 0.0), (0.0, 0.0, 0.0)]
        with self.assertRaisesRegex(ValueError, "integer"):
            divide.by_count(line, True)
        with self.assertRaisesRegex(ValueError, "integer"):
            divide.by_count(line, 2.5)
        with self.assertRaisesRegex(ValueError, ">= 1"):
            divide.by_count(line, 0)
        with self.assertRaisesRegex(ValueError, "number"):
            divide.by_length(line, "abc")
        with self.assertRaisesRegex(ValueError, "positive"):
            divide.by_length(line, 0.0)
        with self.assertRaisesRegex(ValueError, "longer than the curve"):
            divide.by_length(line, 11.0)
        with self.assertRaisesRegex(ValueError, "zero length"):
            divide.by_count(zero, 2)
        with self.assertRaisesRegex(ValueError, "cannot be placed"):
            divide.by_chord(square, 15.0)
        for huge_n in (1_000_000, 10**30):
            with self.assertRaisesRegex(ValueError, "maximum point limit") as ctx:
                divide.by_count(line, huge_n)
            self.assertNotIsInstance(ctx.exception, divide.NativeDivideError)

    def test_missing_or_empty_library_fails_closed(self):
        line = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)]
        os.environ["NARWHAL_PURE_CORE"] = ""
        divide._reset_for_tests()
        self.assertFalse(divide.available())
        with self.assertRaises(divide.NativeDivideError):
            divide.by_count(line, 2)
        os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_pure_core_library.dll")
        divide._reset_for_tests()
        with self.assertRaises(divide.NativeDivideError):
            divide.by_length(line, 2.0)


if __name__ == "__main__":
    unittest.main()
