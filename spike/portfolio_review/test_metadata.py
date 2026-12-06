#!/usr/bin/env python3
"""Real in-process boundary parity, fallback tests and end-to-end timings."""
import argparse
import ctypes
import importlib
import json
import math
import os
from pathlib import Path
import random
import statistics
import struct
import sys
import tempfile
import time
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
p = argparse.ArgumentParser()
p.add_argument("--library", default=os.environ.get("NARWHAL_PURE_CORE"))
p.add_argument("--bench", action="store_true")
args = p.parse_args()
if not args.library:
    p.error("--library or NARWHAL_PURE_CORE is required; native tests may not silently skip")
os.environ["NARWHAL_PURE_CORE"] = str(Path(args.library).resolve())
package = types.ModuleType("metadata_review_app")
package.__path__ = [str(ROOT / "narwhal3d")]
sys.modules[package.__name__] = package
aci = importlib.import_module(package.__name__ + ".aci_colors")
widths = importlib.import_module(package.__name__ + ".printwidths")
native = importlib.import_module(package.__name__ + ".native_metadata")
# Independent test-only oracle over the nine fixed standard colours; it is not
# extracted from production code or from the retired archive.
STANDARD = {1: (255, 0, 0), 2: (255, 255, 0), 3: (0, 255, 0), 4: (0, 255, 255),
            5: (0, 0, 255), 6: (255, 0, 255), 7: (255, 255, 255), 8: (128, 128, 128),
            9: (192, 192, 192)}


def reference_rgb(rgb):
    r, g, b = (float(c) for c in rgb)
    for index in range(1, 10):
        if (r, g, b) == tuple(float(v) for v in STANDARD[index]):
            return index, True
    best_index, best_distance = 1, float("inf")
    for index in range(1, 10):
        tr, tg, tb = (float(v) for v in STANDARD[index])
        distance = (r - tr) ** 2 + (g - tg) ** 2 + (b - tb) ** 2
        if distance < best_distance:
            best_distance, best_index = distance, index
    return best_index, False


def reference_widths(text):
    """Independent test oracle; production contains no Python width parser."""
    values, warnings = [], []
    for number, line in enumerate(text.splitlines(), 1):
        word = line.strip()
        if not word or word.startswith((";", "//")):
            continue
        try:
            value = float(word)
        except ValueError:
            warnings.append(f"line {number}: {word!r} is not a number")
            continue
        if not math.isfinite(value) or value <= 0:
            warnings.append(f"line {number}: {value!r} is not a finite number larger than 0")
        else:
            values.append(value)
    return sorted(set(values)), warnings


class MetadataTests(unittest.TestCase):
    def test_native_exports_are_really_used(self):
        before = native.status()["calls"]
        self.assertEqual(aci.rgb_to_aci((160, 160, 160)), (8, False))
        self.assertEqual(native.widths_from_text("2\n1\n2\nNaN"), reference_widths("2\n1\n2\nNaN"))
        after = native.status()["calls"]
        self.assertEqual(after["rgb"], before["rgb"] + 1)
        self.assertEqual(after["widths"], before["widths"] + 1)

    def test_colors_differential_and_ties(self):
        rng = random.Random(9081)
        values = [(255, 0, 0), (255, 127.5, 0), (0, 127.5, 255), (160, 160, 160)]
        values += [tuple(rng.uniform(0, 255) for _ in range(3)) for _ in range(5000)]
        for rgb in values:
            self.assertEqual(aci.rgb_to_aci(rgb), reference_rgb(rgb), rgb)

    def test_python_coercion_and_errors_stay_authoritative(self):
        class FloatSubclass(float):
            pass
        class ListSubclass(list):
            pass
        for rgb, message in (
                (None, "rgb must be a 3-tuple, got NoneType"),
                ("red", "rgb must be a 3-tuple, got str"),
                ([], "rgb must have exactly 3 components, got 0"),
                ([True, 2, 3], "rgb components must be numbers, got bool"),
                ([float("nan"), 0, 0], "rgb component out of range (0-255): nan"),
                ([10**80, 0, 0], f"rgb component out of range (0-255): {10**80}"),
                ([1, 2, "3"], "rgb components must be numbers, got str"),
                ([256, "bad", 0], "rgb component out of range (0-255): 256")):
            with self.assertRaises(ValueError) as current:
                aci.rgb_to_aci(rgb)
            self.assertEqual(str(current.exception), message)
        self.assertEqual(aci.rgb_to_aci(ListSubclass([FloatSubclass(255), 0, 0])), (1, True))
        self.assertEqual(aci.aci_to_rgb(10), (None, "ACI 10-255 not implemented yet"))

    def test_widths_differential(self):
        rng = random.Random(450)
        alphabet = "0123456789eE_+-. infaN;/'\"\n\r\t\x00\x1c\u00a0\u0661\u2028"
        cases = ["", "\ufeff0.5", ";comment\r\n0.5\r0.5\rNaN", "1_0\n١.٥\nInfinity", "2\n1\n2\n0\nbad"]
        cases += ["".join(rng.choice(alphabet) for _ in range(rng.randrange(250))) for _ in range(2000)]
        for text in cases:
            actual = native.widths_from_text(text)
            if actual is None and not text.isascii() and native.unicodedata.unidata_version != "15.1.0":
                continue
            self.assertEqual(actual, reference_widths(text), repr(text))
        self.assertIsNone(native.widths_from_text("\ud800"))

    def test_file_io_newlines_decoding_and_native_only(self):
        with tempfile.TemporaryDirectory() as directory:
            file = Path(directory) / "widths.txt"
            file.write_bytes(b";comment\r\n" * 30 + b"2\r1\r\n0\r\nbad")
            before = native.status()["calls"]["widths"]
            self.assertEqual(widths.read_widths(file), reference_widths(file.read_text()))
            self.assertEqual(native.status()["calls"]["widths"], before + 1)
            file.write_bytes(b"1\n2")
            self.assertEqual(widths.read_widths(file), ([1.0, 2.0], []))
            self.assertEqual(native.status()["calls"]["widths"], before + 2)
            file.write_bytes(b"\xff")
            with self.assertRaises(UnicodeDecodeError): widths.read_widths(file)
            with self.assertRaises(FileNotFoundError): widths.read_widths(file.with_name("absent"))

    def test_missing_or_malformed_native_routes_fall_back(self):
        with patch.object(native, "_bindings", return_value=(None, None, None)):
            with self.assertRaises(RuntimeError):
                aci.rgb_to_aci((160, 160, 160))
            self.assertIsNone(native.widths_from_text("1\n2"))
        with patch.object(native, "_bindings", return_value=(None, lambda *_: 9999, None)):
            with self.assertRaises(RuntimeError):
                aci.rgb_to_aci((160, 160, 160))
        for payload in (struct.pack("<I", 0xffffffff) + b"\x00" * 4,
                        struct.pack("<IdI", 1, float("nan"), 0),
                        struct.pack("<IddI", 2, 2.0, 1.0, 0),
                        struct.pack("<III", 0, 1, 1) + b"\xff"):
            def broken(data, length, output, capacity, needed):
                ctypes.memmove(output, payload, len(payload))
                ctypes.cast(needed, ctypes.POINTER(ctypes.c_size_t))[0] = len(payload)
                return 0
            with patch.object(native, "_bindings", return_value=(None, None, broken)):
                self.assertIsNone(native.widths_from_text("abc"))

    def test_user_text_policy_native_exports_and_refusals(self):
        before = native.status()["calls"]["user_text"]
        self.assertEqual(native.classify_user_text_key("Material"), native.KEY_ALLOWED)
        self.assertEqual(native.classify_user_text_key(".hidden"), native.KEY_ALLOWED)
        self.assertEqual(native.classify_user_text_key("Part:Code"), native.KEY_ALLOWED)
        self.assertEqual(native.classify_user_text_key(""), native.KEY_EMPTY)
        self.assertEqual(native.classify_user_text_key("  \t "), native.KEY_WHITESPACE_ONLY)
        self.assertEqual(native.classify_user_text_key("bad\0key"), native.KEY_NUL_BYTE)
        self.assertEqual(native.classify_user_text_key("Narwhal3D:Recipe"), native.KEY_RESERVED_RECIPE)
        self.assertEqual(native.classify_user_text_key(" narwhal3d:recipe "), native.KEY_RESERVED_RECIPE)
        for master_key in (
            "Narwhal3D:KernelShape",
            "Narwhal3D:Representation",
            "Narwhal3D:DocumentForm",
            "Narwhal3D:NativeMasterSHA256",
        ):
            self.assertEqual(native.classify_user_text_key(master_key), native.KEY_RESERVED_MASTER, master_key)
        for identity_key in (
            "Narwhal3D:Picture",
            "Narwhal3D:LibraryPicture",
            "Narwhal3D:Cage",
            "Narwhal3D:SnapFeature",
            "NarwhalAI.Batch",
            "NarwhalAI.Component",
        ):
            self.assertEqual(native.classify_user_text_key(identity_key), native.KEY_RESERVED_IDENTITY, identity_key)

        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Material", object_found=False,
            ),
            native.DECISION_REFUSE_MISSING_OBJECT,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Narwhal3D:Recipe", object_found=True, sdk_qualified=True,
            ),
            native.DECISION_REFUSE_RESERVED_RECIPE_KEY,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Narwhal3D:KernelShape", object_found=True, sdk_qualified=True,
            ),
            native.DECISION_REFUSE_RESERVED_MASTER_KEY,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="NarwhalAI.Batch", object_found=True, sdk_qualified=True,
            ),
            native.DECISION_REFUSE_RESERVED_IDENTITY_KEY,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, object_locked=True, sdk_qualified=True,
            ),
            native.DECISION_REFUSE_LOCKED_OBJECT,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, proxy_only=True, sdk_qualified=True,
            ),
            native.DECISION_REFUSE_PROXY_ONLY,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, sdk_qualified=False,
            ),
            native.DECISION_REFUSE_SDK_UNQUALIFIED,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, sdk_qualified=True,
            ),
            native.DECISION_ALLOW_SET,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, sdk_qualified=True,
                removing=True, has_existing=True,
            ),
            native.DECISION_ALLOW_REMOVE,
        )
        self.assertEqual(
            native.qualify_object_user_text(
                attach_to=native.ATTACH_OBJECT, key="Material", object_found=True, sdk_qualified=True,
                removing=True, has_existing=False,
            ),
            native.DECISION_NOOP_UNCHANGED,
        )
        after = native.status()["calls"]["user_text"]
        self.assertGreater(after, before)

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


def median_ns(function, loops):
    rounds = []
    for _ in range(5):
        start = time.perf_counter_ns()
        for _ in range(loops): function()
        rounds.append((time.perf_counter_ns() - start) / loops)
    return round(statistics.median(rounds))


result = unittest.TextTestRunner(verbosity=1).run(unittest.defaultTestLoader.loadTestsFromTestCase(MetadataTests))
if not result.wasSuccessful(): raise SystemExit(1)
if args.bench:
    records = []
    for rgb in ((255, 0, 0), (160, 160, 160), (13.2, 111.7, 199.4)):
        records.append(dict(case="rgb-" + str(rgb), python_ns=median_ns(lambda: reference_rgb(rgb), 20000),
                            native_ns=median_ns(lambda: aci.rgb_to_aci(rgb), 20000)))
    with tempfile.TemporaryDirectory() as directory:
        file = Path(directory) / "widths.txt"
        for repetitions in (1, 150, 3000):
            text = "; standard widths\n0.13\n0.18\n0.25\n0.35\n0.5\n0.7\n1\n2\n" * repetitions
            file.write_text(text)
            def baseline():
                with file.open(encoding="utf-8") as f: return reference_widths(f.read())
            loops = max(3, 1500 // repetitions)
            records.append(dict(case="file-" + str(len(text)), python_ns=median_ns(baseline, loops),
                                native_ns=median_ns(lambda: widths.read_widths(file), loops)))
    print(json.dumps(records, indent=2))
    print("Native calls:", native.status()["calls"])
