#!/usr/bin/env python3
"""Minimal Python host-adapter smoke for native_metadata.py.

Pure ACI colour mapping, print-width parsing, and user-text policy tests live in
`native/pure_core/tests/{aci_colors_host_cases,printwidths_host_cases,metadata_host_cases}.rs`.
"""
import argparse
import importlib
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
p = argparse.ArgumentParser()
p.add_argument("--library", default=os.environ.get("NARWHAL_PURE_CORE"))
args = p.parse_args()
if not args.library:
    p.error("--library or NARWHAL_PURE_CORE is required; native tests may not silently skip")
if not Path(args.library).is_file():
    p.error(f"native library not found: {args.library}")
os.environ["NARWHAL_PURE_CORE"] = str(Path(args.library).resolve())

package = types.ModuleType("metadata_review_app")
package.__path__ = [str(ROOT / "narwhal3d")]
sys.modules[package.__name__] = package
native = importlib.import_module(package.__name__ + ".native_metadata")


class MetadataHostTests(unittest.TestCase):
    def test_module_surface_and_native_exports_used(self):
        self.assertNotIn("bpy", sys.modules)
        before = dict(native.status()["calls"])
        self.assertEqual(native.widths_from_text("2\n1\n2\nNaN"), ([1.0, 2.0], ["line 4: nan is not a finite number larger than 0"]))
        self.assertEqual(native.classify_user_text_key("Material"), native.KEY_ALLOWED)
        self.assertEqual(
            native.qualify_object_user_text(attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, sdk_qualified=True),
            native.DECISION_ALLOW_SET,
        )
        after = native.status()["calls"]
        self.assertEqual(after["widths"], before["widths"] + 1)
        self.assertGreater(after["user_text"], before["user_text"])

    def test_aci_display_colours_come_from_the_native_table(self):
        self.assertEqual(native.aci_display_rgb(9), (192, 192, 192))
        self.assertEqual(native.aci_display_rgb(7), (0, 0, 0))
        self.assertEqual(native.aci_display_rgb(-1), (255, 0, 0))
        for bad in (0, 256, True, "9", 9.0, None, 1 << 70):
            self.assertIsNone(native.aci_display_rgb(bad), bad)

    def test_missing_or_malformed_native_routes_refuse(self):
        with patch.object(native, "_bindings", return_value=(None, None)):
            self.assertIsNone(native.widths_from_text("1\n2"))
        with patch.object(native, "_aci_binding", return_value=None):
            with self.assertRaises(RuntimeError):
                native.aci_display_rgb(9)
        with patch.object(native, "_aci_binding", return_value=lambda *_: 0xFF000000):
            with self.assertRaises(RuntimeError):
                native.aci_display_rgb(9)
        with patch.object(native, "_user_text_bindings", return_value=(None, None, None)):
            with self.assertRaises(RuntimeError):
                native.classify_user_text_key("Material")
            with self.assertRaises(RuntimeError):
                native.qualify_object_user_text(attach_to=native.ATTACH_OBJECT, key="Material", object_found=True)
        with patch.object(native, "_user_text_bindings", return_value=(None, lambda *_: 9999, lambda *_: 9999)):
            with self.assertRaises(RuntimeError):
                native.classify_user_text_key("Material")
            with self.assertRaises(RuntimeError):
                native.qualify_object_user_text(attach_to=native.ATTACH_OBJECT, key="Material", object_found=True)


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=1).run(unittest.defaultTestLoader.loadTestsFromTestCase(MetadataHostTests))
    if not result.wasSuccessful():
        raise SystemExit(1)
