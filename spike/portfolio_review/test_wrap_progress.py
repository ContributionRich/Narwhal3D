#!/usr/bin/env python3
"""No hang/OOM: a wrap that can never make progress refuses after bounded measurement.

The Python `textfield.wrap_spans` was retired to ui_core (#364); this now drives the
native session the app uses. The guard's mutation (removing the NoProgress refusal goes
RED) lives with the implementation: native/ui_core/src/layout_algorithm.rs
`wrap_progress_tests`.
"""
import importlib.util
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("_wrap_progress_native", ROOT / "narwhal3d/native_text_layout.py")
native = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = native
spec.loader.exec_module(native)


def session(width):
    epoch = native.TextMetricEpoch(font_instance=1, font_revision=1, size=13.0, dpi_scale=1.0,
                                   style_revision=1, shaping_epoch=1, text_revision=1,
                                   wrap_width=width)
    return native.NativeTextLayoutSession(epoch), epoch


class WrapTests(unittest.TestCase):
    def wrap(self, text, width, measure):
        s, epoch = session(width)
        return s.wrap_spans(text, width, measure, epoch=epoch)

    def test_no_progress_refuses_without_unbounded_spans(self):
        for width, invalid_metric in ((-1.0, False), (float("nan"), False), (0.0, True)):
            calls = []
            def measure(text):
                calls.append(text)
                if len(calls) > 12:
                    raise RuntimeError("unbounded wrap detected by test watchdog")
                return max(1, len(text)) if invalid_metric else len(text)
            with self.subTest(width=width), self.assertRaisesRegex(ValueError, "progress"):
                self.wrap("abc", width, measure)
            self.assertLessEqual(len(calls), 12)

    def test_existing_zero_infinite_and_nonadditive_behavior(self):
        self.assertEqual(self.wrap("abc", 0, len), [(0, 1), (1, 2), (2, 3), (3, 3)])
        self.assertEqual(self.wrap("abc", float("inf"), len), [(0, 3)])
        self.assertEqual(self.wrap("", -1, len), [(0, 0)])
        def kerning(text):
            return len(text) * 10 - 8 * text.count("AV")
        self.assertEqual(self.wrap("AV AV", 13, kerning), [(0, 3), (3, 5)])


if __name__ == "__main__":
    unittest.main()
