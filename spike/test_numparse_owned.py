"""Minimal Python host-adapter smoke for the required native number parser ABI 2.

Computational, golden JSON, exact large-rational rounding, and direct C ABI tests live in
Rust (`numparse_host_cases.rs`). This suite keeps only Python-side host boundaries:
type admission, live native routing/counting, missing/stale ABI refusal, malformed replies,
and absence of any Python parser fallback.
"""
import importlib.util
import os
from pathlib import Path
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
_spec = importlib.util.spec_from_file_location("owned_numparse", ROOT / "narwhal3d/numparse.py")
parser = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(parser)
native = parser._native_pure()


class OwnedParserTests(unittest.TestCase):
    def test_host_admission_and_live_native_routing(self):
        self.assertEqual(parser.parse_number(None), (None, "expected a string"))
        self.assertEqual(parser.parse_length("1", None), (None, "expected a model unit string"))
        before = native._native_numparse_calls
        self.assertEqual(parser.parse_number("1-3/4"), (1.75, None))
        self.assertEqual(parser.parse_length("27cm", "Meters"), (0.27, None))
        self.assertEqual(parser.parse_number("1/0"), (None, "not a number: '1/0'"))
        self.assertEqual(parser.parse_length("1", "\ud800"), (None, "unknown model unit: '\\ud800'"))
        self.assertEqual(native._native_numparse_calls - before, 4, "errors must also execute Rust")

    def test_backend_is_required_even_for_invalid_text(self):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "nonexistent-parser-library")}):
            with self.assertRaisesRegex(RuntimeError, "Required Rust number parser"):
                parser.parse_number("not a number")
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            with self.assertRaises(RuntimeError):
                parser.parse_number("1")

    def test_old_abi_and_missing_export_are_installation_errors(self):
        class Function:
            def __init__(self, value): self.value = value
            def __call__(self): return self.value
        for fake in (type("Old", (), {"narwhal_pure_core_parse_abi": Function(1)})(), object()):
            with patch.object(native, "_owned_parse_binding", None), \
                    patch.object(native.ctypes, "CDLL", return_value=fake):
                with self.assertRaises(RuntimeError):
                    parser.parse_number("1")

    def test_malformed_reply_never_becomes_a_number(self):
        cases = ({"code": 123}, {"reserved": 1}, {"value": float("nan")}, {"code": -2, "value": 5},
                 {"code": -4, "start": 2, "end": 1}, {"code": -2, "end": 100}, {"start": 1})
        for fields in cases:
            def corrupt(*args):
                args[-2]._obj.code = 0
                for name, value in fields.items():
                    setattr(args[-2]._obj, name, value)
                return 0
            with patch.object(native, "_required_parse_binding", return_value=corrupt):
                with self.assertRaisesRegex(RuntimeError, "Invalid Rust"):
                    parser.parse_number("1")
        for rc in (0, 1):
            with patch.object(native, "_required_parse_binding", return_value=lambda *args: rc):
                with self.assertRaises(RuntimeError):
                    parser.parse_number("1")

    def test_no_python_parser_or_alternate_authority(self):
        source = (ROOT / "narwhal3d/numparse.py").read_text(encoding="utf-8")
        for marker in ("_BARE", "_bare_value", "_LENGTH_RE", "import re", "legacy", "fallback"):
            self.assertNotIn(marker, source)
        with patch.object(native, "parse_owned", side_effect=RuntimeError("sentinel")):
            with self.assertRaisesRegex(RuntimeError, "sentinel"):
                parser.parse_number("1")


if __name__ == "__main__":
    unittest.main(verbosity=2)
