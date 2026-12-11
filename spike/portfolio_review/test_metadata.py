#!/usr/bin/env python3
"""Minimal Python host-adapter smoke for aci_colors.py & native_metadata.py.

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
aci = importlib.import_module(package.__name__ + ".aci_colors")
native = importlib.import_module(package.__name__ + ".native_metadata")


class MetadataHostTests(unittest.TestCase):
    def test_module_surface_and_native_exports_used(self):
        self.assertNotIn("bpy", sys.modules)
        self.assertTrue(callable(aci.aci_to_rgb) and callable(aci.rgb_to_aci))
        before = dict(native.status()["calls"])
        self.assertEqual(aci.rgb_to_aci((160, 160, 160)), (8, False))
        self.assertEqual(native.widths_from_text("2\n1\n2\nNaN"), ([1.0, 2.0], ["line 4: nan is not a finite number larger than 0"]))
        self.assertEqual(native.classify_user_text_key("Material"), native.KEY_ALLOWED)
        self.assertEqual(
            native.qualify_object_user_text(attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, sdk_qualified=True),
            native.DECISION_ALLOW_SET,
        )
        after = native.status()["calls"]
        self.assertEqual(after["rgb"], before["rgb"] + 1)
        self.assertEqual(after["widths"], before["widths"] + 1)
        self.assertGreater(after["user_text"], before["user_text"])

    def test_python_coercion_and_errors_stay_authoritative(self):
        class FloatSubclass(float):
            pass

        class ListSubclass(list):
            pass

        for rgb, message in (
            (None, "rgb must be a 3-tuple, got NoneType"),
            ("red", "rgb must be a 3-tuple, got str"),
            (True, "rgb must be a 3-tuple, got bool"),
            ([], "rgb must have exactly 3 components, got 0"),
            ((255, 0), "rgb must have exactly 3 components, got 2"),
            ((255, 0, 0, 1), "rgb must have exactly 3 components, got 4"),
            ([True, 2, 3], "rgb components must be numbers, got bool"),
            ([float("nan"), 0, 0], "rgb component out of range (0-255): nan"),
            ([10**80, 0, 0], f"rgb component out of range (0-255): {10**80}"),
            ([1, 2, "3"], "rgb components must be numbers, got str"),
            ([256, "bad", 0], "rgb component out of range (0-255): 256"),
        ):
            with self.assertRaises(ValueError) as current:
                aci.rgb_to_aci(rgb)
            self.assertEqual(str(current.exception), message)

        self.assertEqual(aci.rgb_to_aci(ListSubclass([FloatSubclass(255), 0, 0])), (1, True))
        standard = (
            (1, (255, 0, 0)),
            (2, (255, 255, 0)),
            (3, (0, 255, 0)),
            (4, (0, 255, 255)),
            (5, (0, 0, 255)),
            (6, (255, 0, 255)),
            (7, (255, 255, 255)),
            (8, (128, 128, 128)),
            (9, (192, 192, 192)),
        )
        for index, rgb in standard:
            self.assertEqual(aci.aci_to_rgb(index), (rgb, None))
            self.assertEqual(aci.rgb_to_aci(rgb), (index, True))
        for index in (10, 255):
            self.assertEqual(aci.aci_to_rgb(index), (None, "ACI 10-255 not implemented yet"))
        self.assertEqual(aci.aci_to_rgb(0), (None, "ACI 0 is ByBlock, not a concrete colour"))
        self.assertEqual(aci.aci_to_rgb(256), (None, "ACI 256 is ByLayer, not a concrete colour"))
        for bad_int in (-1, 257):
            self.assertEqual(aci.aci_to_rgb(bad_int), (None, f"ACI index out of range (0-256): {bad_int}"))
        for bad in (1.5, "7", None, True, [1], 9.0):
            self.assertEqual(aci.aci_to_rgb(bad), (None, f"ACI index must be an integer, got {type(bad).__name__}"))

    def test_missing_or_malformed_native_routes_refuse(self):
        with patch.object(native, "_bindings", return_value=(None, None, None)):
            with self.assertRaises(RuntimeError):
                aci.rgb_to_aci((160, 160, 160))
            self.assertIsNone(native.widths_from_text("1\n2"))
        with patch.object(native, "_bindings", return_value=(None, lambda *_: 9999, None)):
            with self.assertRaises(RuntimeError):
                aci.rgb_to_aci((160, 160, 160))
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
