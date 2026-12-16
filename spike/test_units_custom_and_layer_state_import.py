"""Parity, C ABI boundary, refusal, Undo, and persistence tests for Issue #68:
- ``Units`` custom scale (``CustomUnits`` with positive finite metres-per-unit scale)
- ``LayerStateManager`` ``Import`` (`.3dm` state-list merge with ``OURS:`` non-overwriting
  collision policy)

Standalone tests verify ``narwhal3d.native_units_layer_states``, the C ABI exports
in ``narwhal_pure_core``, ``narwhal3d.units``, and ``narwhal3d.layer_states``
directly against the compiled ``narwhal_pure_core`` shared library (DLL/SO).
Host command tests (``NarwhalModel``, ``UnitsCmd``, ``LayerStateManagerCmd``,
Undo/Redo, and ``.3dm`` save/reload) run when ``rhino3dm`` is available.
"""
from __future__ import annotations

import ctypes
import importlib.util
import json
import math
import os
from pathlib import Path
import struct
import sys
import tempfile
import types
import unittest
from unittest.mock import patch
import zlib

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg


def _load_pkg_module(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


native_uls = _load_pkg_module(
    "native_units_layer_states", "narwhal3d/native_units_layer_states.py"
)
native_document = _load_pkg_module("native_document", "narwhal3d/native_document.py")
_load_pkg_module("native_unit_table", "narwhal3d/native_unit_table.py")
_load_pkg_module("native_unit_ops", "narwhal3d/native_unit_ops.py")
units = _load_pkg_module("units", "narwhal3d/units.py")
layer_states = _load_pkg_module("layer_states", "narwhal3d/layer_states.py")

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _oracle_key(name):
    return str(name).strip().casefold()


def _oracle_plan_import(existing, incoming):
    existing_keys = {_oracle_key(n) for n in existing}
    decisions = []
    added = []
    skipped = []
    for name in incoming:
        if _oracle_key(name) in existing_keys:
            decisions.append(1)
            skipped.append(name)
        else:
            decisions.append(0)
            added.append(name)
    return tuple(decisions), tuple(added), tuple(skipped)


def _pack_blob(names):
    parts = [struct.pack("<I", len(names))]
    for name in names:
        raw = name.encode("utf-8")
        parts.append(struct.pack("<I", len(raw)))
        parts.append(raw)
    return b"".join(parts)


def _sample_records(suffix="1", visible=True, locked=False):
    return [
        {
            "Id": f"00000000-0000-0000-0000-00000000000{suffix}",
            "Name": f"Layer{suffix}",
            "Color": (10, 20, 30, 255),
            "Visible": visible,
            "Locked": locked,
            "PlotColor": (0, 0, 0, 255),
            "PlotWeight": 0.25,
        }
    ]


class CustomUnitsAndLayerStateNativeTests(unittest.TestCase):
    def setUp(self):
        native_uls._reset_for_tests()

    def test_custom_unit_scale_validation_and_conversion_parity(self):
        for meters in (1e-9, 0.25, 1.0, 0.001, 2.54, 1e-6, 1e4, 1e9):
            before = native_uls._native_calls
            validated, scale_mm = native_uls.validate_custom_unit_scale(meters)
            self.assertEqual(native_uls._native_calls, before + 1)
            self.assertEqual(validated, float(meters))
            self.assertAlmostEqual(scale_mm, meters * 1000.0, delta=abs(meters * 1000.0) * 1e-12)
            self.assertEqual(units.validate_custom_scale(meters), float(meters))

        # String representations stored in File3dm.Strings must also validate to float.
        self.assertEqual(native_uls.validate_custom_unit_scale("0.5"), (0.5, 500.0))
        self.assertEqual(native_uls.validate_custom_unit_scale(repr(0.25)), (0.25, 250.0))

        # Custom <-> Fixed and Custom <-> Custom conversions
        self.assertAlmostEqual(
            units.conversion_scale(
                "Millimeters", "CustomUnits", to_meters_per_custom=0.5
            ),
            1.0 / 500.0,
            places=15,
        )
        self.assertAlmostEqual(
            units.conversion_scale(
                "CustomUnits", "Inches", from_meters_per_custom=0.254
            ),
            10.0,
            places=12,
        )
        self.assertAlmostEqual(
            units.conversion_scale(
                "CustomUnits",
                "CustomUnits",
                from_meters_per_custom=0.5,
                to_meters_per_custom=0.25,
            ),
            2.0,
            places=15,
        )
        self.assertAlmostEqual(
            units.scale_factor("CustomUnits", "Millimeters", meters_per_custom=0.25),
            250.0,
            places=12,
        )

    def test_custom_unit_name_rules_live_in_rust(self):
        plan = native_uls.plan_custom_unit_name
        before = native_uls._native_calls
        self.assertEqual(plan("  furlongs ", None, True, False), "furlongs")
        self.assertEqual(native_uls._native_calls, before + 1)
        self.assertEqual(plan("ångströms", "old", True, True), "ångströms")
        self.assertEqual(plan(None, "furlongs", True, True), "furlongs")
        self.assertIsNone(plan(None, "furlongs", True, False))
        self.assertIsNone(plan(None, "furlongs", False, True))
        for name, custom, reason in (
            ("", True, "empty"), (" \t ", True, "empty"), ("fur\nlongs", True, "control"),
            ("a" * 257, True, "longer than 256 bytes"), ("é" * 129, True, "longer than 256 bytes"),
            ("a" * 20_000, True, "longer than 256 bytes"), ("\ud800", True, "not valid text"),
            ("furlongs", False, "only valid with CustomUnits"),
        ):
            with self.subTest(name=name[:12]), self.assertRaisesRegex(ValueError, reason):
                plan(name, None, custom, True)

    def test_custom_unit_scale_refuses_invalid_and_out_of_range_values(self):
        for bad in (
            0, 0.0, -0.0, -1.5, math.nan, math.inf, -math.inf,
            1e309, "1e309", 1e308, 1e300, 1e10, 1e-10, 1e-300,
            True, False, "bad", "nan", "inf", None,
        ):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    native_uls.validate_custom_unit_scale(bad)
                with self.assertRaises(ValueError):
                    units.validate_custom_scale(bad)

        # Out-of-range finite scales must report the documented range [1e-9, 1e9] by name
        # and must also be refused through units.conversion_scale / units.scale_factor.
        for oor in (1e-10, 1e10, 1e300):
            with self.assertRaisesRegex(ValueError, r"1e-0?9.*1e\+0?9"):
                native_uls.validate_custom_unit_scale(oor)
            with self.assertRaisesRegex(ValueError, r"1e-0?9.*1e\+0?9"):
                units.conversion_scale("CustomUnits", "Millimeters", from_meters_per_custom=oor)
            with self.assertRaisesRegex(ValueError, r"1e-0?9.*1e\+0?9"):
                units.scale_factor("CustomUnits", "Millimeters", meters_per_custom=oor)

        with self.assertRaises(ValueError):
            units.conversion_scale("CustomUnits", "Millimeters")
        with self.assertRaises(ValueError):
            units.conversion_scale("Millimeters", "CustomUnits")

    def test_layer_state_import_plan_parity_and_merge_policy(self):
        existing = ["Base", "Detail", "Straße"]
        incoming = [" base ", "Draft", "DETAIL", "Print", "STRASSE"]
        before = native_uls._native_calls
        decisions, added, skipped = native_uls.plan_layer_state_import(existing, incoming)
        self.assertEqual(native_uls._native_calls, before + 1)
        self.assertEqual((decisions, added, skipped), _oracle_plan_import(existing, incoming))

        # Pure LayerStateManager.merge_from preserves existing on clash and adds new ones
        mgr = layer_states.LayerStateManager()
        base_rec = _sample_records("1", visible=True, locked=False)
        mgr.save("Base", base_rec)

        inc = layer_states.LayerStateManager()
        inc.save(" base ", _sample_records("1", visible=False, locked=True))
        inc.save("Draft", _sample_records("2", visible=False, locked=False))
        inc.save("Print", _sample_records("3", visible=True, locked=True))

        report = mgr.merge_from(inc)
        self.assertEqual(
            report, {"added": ("Draft", "Print"), "skipped": (" base ",), "unmatched": ()}
        )
        self.assertEqual(mgr.list(), ["Base", "Draft", "Print"])
        # Existing "Base" was NOT overwritten
        self.assertEqual(mgr.restore("Base"), base_rec)
        self.assertEqual(mgr.restore("Draft")[0]["Visible"], False)
        self.assertEqual(mgr.restore("Print")[0]["Locked"], True)

    def test_layer_state_import_atomic_all_or_nothing_on_second_state_refusal(self):
        # Case 1: 2nd of 2 incoming states has a refused (blank) name -> zero states added.
        mgr = layer_states.LayerStateManager()
        base_rec = _sample_records("1", visible=True, locked=False)
        mgr.save("Existing", base_rec)

        malformed = layer_states.LayerStateManager()
        malformed._order = ["GoodFirst", "   "]
        malformed._states = {
            "goodfirst": ("GoodFirst", _sample_records("2", visible=False, locked=True)),
            "": ("   ", _sample_records("3", visible=False, locked=False)),
        }
        with self.assertRaisesRegex(ValueError, "blank or duplicate"):
            mgr.merge_from(malformed)
        self.assertEqual(mgr.list(), ["Existing"])
        self.assertEqual(mgr.restore("Existing"), base_rec)

        # Case 2: 2nd of 2 states fails layer-mapping ambiguity -> zero states added (not even 1st!).
        target_layers = [
            {"Id": "dst-0", "Name": "Default", "ParentLayerId": "00000000-0000-0000-0000-000000000000"},
            {"Id": "dst-arch", "Name": "Arch", "ParentLayerId": "00000000-0000-0000-0000-000000000000"},
            {"Id": "dst-struct", "Name": "Struct", "ParentLayerId": "00000000-0000-0000-0000-000000000000"},
            {"Id": "dst-w1", "Name": "Walls", "ParentLayerId": "dst-arch"},
            {"Id": "dst-w2", "Name": "Walls", "ParentLayerId": "dst-struct"},
        ]
        inc = layer_states.LayerStateManager()
        inc.save("FirstValid", [{
            "Id": "src-0", "Name": "Default", "Color": (10, 20, 30, 255),
            "Visible": False, "Locked": False, "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.25,
        }])
        inc.save("SecondAmbiguous", [{
            "Id": "src-amb", "Name": "Walls", "Color": (10, 20, 30, 255),
            "Visible": False, "Locked": True, "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.25,
        }])
        with self.assertRaisesRegex(ValueError, "SecondAmbiguous.*ambiguous.*Walls"):
            mgr.merge_from(inc, target_layers=target_layers)
        # Atomic guarantee: "FirstValid" must NOT have been added.
        self.assertEqual(mgr.list(), ["Existing"])
        self.assertEqual(mgr.restore("Existing"), base_rec)

    def test_layer_state_import_remaps_ids_by_full_path_and_leaf_name(self):
        zero = "00000000-0000-0000-0000-000000000000"
        target_layers = [
            {"Id": "dst-0", "Name": "Default", "ParentLayerId": zero,
             "Color": (0, 0, 0, 255), "Visible": True, "Locked": False,
             "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
            {"Id": "dst-arch", "Name": "Arch", "ParentLayerId": zero,
             "Color": (0, 0, 0, 255), "Visible": True, "Locked": False,
             "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
            {"Id": "dst-struct", "Name": "Struct", "ParentLayerId": zero,
             "Color": (0, 0, 0, 255), "Visible": True, "Locked": False,
             "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
            {"Id": "dst-arch-walls", "Name": "Walls", "ParentLayerId": "dst-arch",
             "Color": (255, 0, 0, 255), "Visible": True, "Locked": False,
             "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
            {"Id": "dst-struct-walls", "Name": "Walls", "ParentLayerId": "dst-struct",
             "Color": (0, 0, 255, 255), "Visible": True, "Locked": False,
             "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
            {"Id": "dst-doors", "Name": "Doors", "ParentLayerId": zero,
             "Color": (0, 255, 0, 255), "Visible": True, "Locked": False,
             "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
        ]
        source_layers = [
            {"Id": "src-arch", "Name": "Arch", "ParentLayerId": zero},
            {"Id": "src-arch-walls", "Name": "Walls", "ParentLayerId": "src-arch"},
            {"Id": "src-legacy", "Name": "Legacy", "ParentLayerId": zero},
            {"Id": "src-doors", "Name": "Doors", "ParentLayerId": "src-legacy"},
        ]
        inc = layer_states.LayerStateManager()
        inc.save("Imported", [
            {"Id": "src-arch-walls", "Name": "Walls", "Color": (255, 0, 0, 255),
             "Visible": False, "Locked": True, "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.5},
            {"Id": "src-doors", "Name": "Doors", "Color": (0, 255, 0, 255),
             "Visible": False, "Locked": False, "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.25},
        ])

        mgr = layer_states.LayerStateManager()
        report = mgr.merge_from(inc, target_layers=target_layers, source_layers=source_layers)
        self.assertEqual(report, {"added": ("Imported",), "skipped": (), "unmatched": ()})

        live_records = [
            {k: rec[k] for k in layer_states.LAYER_FIELDS} for rec in target_layers
        ]
        restored = mgr.restore("Imported", live_records)
        by_id = {rec["Id"]: rec for rec in restored}
        # Exact full-path match changed Arch::Walls and left Struct::Walls untouched
        self.assertFalse(by_id["dst-arch-walls"]["Visible"])
        self.assertTrue(by_id["dst-arch-walls"]["Locked"])
        self.assertTrue(by_id["dst-struct-walls"]["Visible"])
        self.assertFalse(by_id["dst-struct-walls"]["Locked"])
        # Unique leaf-name fallback changed Doors
        self.assertFalse(by_id["dst-doors"]["Visible"])

        # Unmatched source layers are reported explicitly in merge_from's result
        inc_extra = layer_states.LayerStateManager()
        inc_extra.save("WithExtra", [
            {"Id": "src-arch-walls", "Name": "Walls", "Color": (255, 0, 0, 255),
             "Visible": True, "Locked": False, "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
            {"Id": "src-windows", "Name": "Windows", "Color": (0, 0, 255, 255),
             "Visible": False, "Locked": False, "PlotColor": (0, 0, 0, 255), "PlotWeight": 0.0},
        ])
        report_extra = mgr.merge_from(
            inc_extra, target_layers=target_layers, source_layers=source_layers
        )
        self.assertEqual(
            report_extra,
            {"added": ("WithExtra",), "skipped": (), "unmatched": ("Windows",)},
        )

        # Direct Rust hierarchy remap adapter check
        tl = [
            ("dst-0", zero, "Default"),
            ("dst-a", zero, "Arch"),
            ("dst-s", zero, "Struct"),
            ("dst-aw", "dst-a", "Walls"),
            ("dst-sw", "dst-s", "Walls"),
        ]
        sl = [
            ("src-a", zero, "Arch"),
            ("src-aw", "src-a", "Walls"),
            ("src-u", zero, "Unmatched"),
        ]
        self.assertEqual(
            native_uls.remap_layer_state_hierarchy(
                tl, sl, ["src-aw", "src-u"], ["Walls", "Unmatched"]
            ),
            (3, None),
        )
        with self.assertRaisesRegex(ValueError, "ambiguous layer match.*Walls"):
            native_uls.remap_layer_state_hierarchy(
                tl, [("src-top", zero, "Walls")], ["src-top"], ["Walls"], state_name="Amb"
            )

    def test_layer_state_import_refuses_empty_blank_and_duplicate_inputs(self):
        with self.assertRaisesRegex(ValueError, "no saved layer states"):
            native_uls.plan_layer_state_import(["Base"], [])
        with self.assertRaisesRegex(ValueError, "blank or duplicate"):
            native_uls.plan_layer_state_import(["Base"], ["Draft", "   "])
        with self.assertRaisesRegex(ValueError, "blank or duplicate"):
            native_uls.plan_layer_state_import(["Base"], ["Draft", "draft"])
        with self.assertRaisesRegex(ValueError, "blank or duplicate"):
            native_uls.plan_layer_state_import(["Base", " base "], ["Draft"])

    def test_direct_c_abi_short_buffer_and_error_contracts(self):
        native_uls._binding()
        lib = native_uls._cache[2]
        plan_fn = lib.narwhal_pure_core_plan_layer_state_import_v1
        scale_fn = lib.narwhal_pure_core_validate_custom_unit_scale_v1

        existing_blob = _pack_blob(["Base"])
        incoming_blob = _pack_blob(["base", "Draft", "Print"])
        e_buf = (ctypes.c_uint8 * len(existing_blob)).from_buffer_copy(existing_blob)
        i_buf = (ctypes.c_uint8 * len(incoming_blob)).from_buffer_copy(incoming_blob)

        sentinel = native_uls._SENTINEL_U8
        out_buf = (ctypes.c_uint8 * 4)(sentinel, sentinel, sentinel, sentinel)
        out_len = ctypes.c_size_t(0xDEAD)

        # Short buffer (cap=2 < 3) returns 1, writes out_len=3, leaves out_buf untouched.
        rc_short = plan_fn(
            e_buf, len(existing_blob), i_buf, len(incoming_blob),
            out_buf, 2, ctypes.byref(out_len),
        )
        self.assertEqual(rc_short, 1)
        self.assertEqual(out_len.value, 3)
        self.assertEqual(list(out_buf), [sentinel] * 4)

        # Zero-capacity size query returns 1 with null output buffer.
        out_len.value = 0
        rc_query = plan_fn(
            e_buf, len(existing_blob), i_buf, len(incoming_blob),
            None, 0, ctypes.byref(out_len),
        )
        self.assertEqual(rc_query, 1)
        self.assertEqual(out_len.value, 3)

        # Malformed trailing blob returns -1 and leaves out_len & out_buf untouched.
        bad_blob = incoming_blob + b"\x00"
        b_buf = (ctypes.c_uint8 * len(bad_blob)).from_buffer_copy(bad_blob)
        out_len.value = 999
        rc_bad = plan_fn(
            e_buf, len(existing_blob), b_buf, len(bad_blob),
            out_buf, 4, ctypes.byref(out_len),
        )
        self.assertEqual(rc_bad, -1)
        self.assertEqual(out_len.value, 999)
        self.assertEqual(list(out_buf), [sentinel] * 4)

        # Success writes exact decisions and leaves trailing sentinel slot untouched.
        rc_ok = plan_fn(
            e_buf, len(existing_blob), i_buf, len(incoming_blob),
            out_buf, 4, ctypes.byref(out_len),
        )
        self.assertEqual(rc_ok, 0)
        self.assertEqual(out_len.value, 3)
        self.assertEqual(list(out_buf), [1, 0, 0, sentinel])

        # Custom scale C ABI leaves sentinel untouched on refusal (2) and out-of-range (5), writes on OK (0).
        box = native_uls._sentinel_f64()
        self.assertEqual(scale_fn(-1.0, ctypes.byref(box)), 2)
        self.assertTrue(native_uls._untouched_f64(box))
        self.assertEqual(scale_fn(1e300, ctypes.byref(box)), 5)
        self.assertTrue(native_uls._untouched_f64(box))
        self.assertEqual(scale_fn(1e-10, ctypes.byref(box)), 5)
        self.assertTrue(native_uls._untouched_f64(box))
        self.assertEqual(scale_fn(0.25, ctypes.byref(box)), 0)
        self.assertEqual(box.value, 250.0)

        # Layer remap C ABI: short buffer (1), OK (0), ambiguous target (6), ambiguous source (7).
        remap_fn = lib.narwhal_pure_core_remap_layer_state_targets_v1
        tp = _pack_blob(["Default", "Arch::Walls", "Struct::Walls"])
        tn = _pack_blob(["Default", "Walls", "Walls"])
        sp = _pack_blob(["Arch::Walls", "Missing"])
        sn = _pack_blob(["Walls", "Missing"])
        tp_b = (ctypes.c_uint8 * len(tp)).from_buffer_copy(tp)
        tn_b = (ctypes.c_uint8 * len(tn)).from_buffer_copy(tn)
        sp_b = (ctypes.c_uint8 * len(sp)).from_buffer_copy(sp)
        sn_b = (ctypes.c_uint8 * len(sn)).from_buffer_copy(sn)
        u32_sent = native_uls._SENTINEL_U32
        r_out = (ctypes.c_uint32 * 3)(u32_sent, u32_sent, u32_sent)
        r_len = ctypes.c_size_t(0xDEAD)

        self.assertEqual(
            remap_fn(tp_b, len(tp), tn_b, len(tn), sp_b, len(sp), sn_b, len(sn), r_out, 1, ctypes.byref(r_len)),
            1,
        )
        self.assertEqual(r_len.value, 2)
        self.assertEqual(list(r_out), [u32_sent] * 3)

        self.assertEqual(
            remap_fn(tp_b, len(tp), tn_b, len(tn), sp_b, len(sp), sn_b, len(sn), r_out, 3, ctypes.byref(r_len)),
            0,
        )
        self.assertEqual(r_len.value, 2)
        self.assertEqual(list(r_out), [1, native_uls.LAYER_UNMAPPED, u32_sent])

        amb = _pack_blob(["Default", "Walls"])
        amb_b = (ctypes.c_uint8 * len(amb)).from_buffer_copy(amb)
        r_out2 = (ctypes.c_uint32 * 2)(u32_sent, u32_sent)
        self.assertEqual(
            remap_fn(tp_b, len(tp), tn_b, len(tn), amb_b, len(amb), amb_b, len(amb), r_out2, 2, ctypes.byref(r_len)),
            6,
        )
        self.assertEqual(r_len.value, 1)
        self.assertEqual(list(r_out2), [u32_sent, u32_sent])

    def test_missing_empty_stale_and_corrupted_native_refuse_without_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            with patch.object(
                native_uls,
                "_signature_from_env",
                return_value=("env", str(Path(tmp) / "missing_lib")),
            ):
                native_uls._reset_for_tests()
                with self.assertRaises(native_uls.NativeUnitsLayerStatesError):
                    native_uls.validate_custom_unit_scale(1.0)
                with self.assertRaises(native_uls.NativeUnitsLayerStatesError):
                    native_uls.plan_layer_state_import(["Base"], ["Draft"])

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_uls._reset_for_tests()
            with self.assertRaises(native_uls.NativeUnitsLayerStatesError):
                native_uls.validate_custom_unit_scale(1.0)

        class BadVersion:
            narwhal_pure_core_abi_version = staticmethod(lambda: 999)

        with patch.object(native_uls, "_cache", None), patch.object(
            native_uls.ctypes, "CDLL", return_value=BadVersion()
        ):
            with self.assertRaises(native_uls.NativeUnitsLayerStatesError):
                native_uls.validate_custom_unit_scale(1.0)

        with patch.object(native_uls, "_cache", None), patch.object(
            native_uls.ctypes, "CDLL", return_value=object()
        ):
            with self.assertRaises(native_uls.NativeUnitsLayerStatesError):
                native_uls.plan_layer_state_import(["Base"], ["Draft"])

        def corrupt_scale_write(_value, out_ptr):
            ctypes.cast(out_ptr, ctypes.POINTER(ctypes.c_double))[0] = 42.0
            return 2

        with patch.object(
            native_uls, "_binding", return_value=(corrupt_scale_write, None, None, None)
        ):
            with self.assertRaisesRegex(
                native_uls.NativeUnitsLayerStatesError, "wrote output on refusal"
            ):
                native_uls.validate_custom_unit_scale(-1.0)

        def corrupt_plan_len(_eb, _el, _ib, _il, _ob, _oc, out_len_ptr):
            ctypes.cast(out_len_ptr, ctypes.POINTER(ctypes.c_size_t))[0] = 99
            return 0

        with patch.object(
            native_uls, "_binding", return_value=(None, None, corrupt_plan_len, None)
        ):
            with self.assertRaisesRegex(
                native_uls.NativeUnitsLayerStatesError, "out-of-range length"
            ):
                native_uls.plan_layer_state_import(["Base"], ["Draft"])

    def test_stale_refusal_strings_removed_from_commands_source(self):
        source = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        self.assertNotIn("needs a custom scale, which is not implemented yet", source)
        self.assertNotIn("LayerStateManager: .3dm import is not implemented yet", source)


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm unavailable")
class CustomUnitsAndLayerStateHostTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        for name, rel in (
            ("cplane", "narwhal3d/cplane.py"),
            ("bridge", "narwhal3d/bridge.py"),
            ("gumball", "narwhal3d/gumball.py"),
            ("osnap", "narwhal3d/osnap.py"),
            ("coords", "narwhal3d/coords.py"),
            ("options", "narwhal3d/options.py"),
            ("undo", "narwhal3d/undo.py"),
            ("divide", "narwhal3d/divide.py"),
            ("project", "narwhal3d/project.py"),
            ("extend", "narwhal3d/extend.py"),
            ("named_cplanes", "narwhal3d/named_cplanes.py"),
            ("selection_state", "narwhal3d/selection_state.py"),
            ("grid_settings", "narwhal3d/grid_settings.py"),
            ("alias_table", "narwhal3d/alias_table.py"),
            ("document_clipboard", "narwhal3d/document_clipboard.py"),
            ("model", "narwhal3d/model.py"),
            ("commands", "narwhal3d/commands.py"),
        ):
            _load_pkg_module(name, rel)
        cls.bridge = sys.modules["narwhal3d.bridge"]
        cls.model = sys.modules["narwhal3d.model"]
        cls.commands = sys.modules["narwhal3d.commands"]
        cls.bridge.refresh_display_objects = lambda ctx, changes: True

    def _make_ctx(self):
        ctx = self.commands.NarwhalContext(self.model.NarwhalModel())
        ctx.selected_objects = lambda: []
        ctx.rebuild_display = lambda: None
        ctx.select_by_names = lambda names: None
        return ctx

    def _drive(self, ctx, cmd_name, lines):
        cmd = type(self.commands.COMMANDS[cmd_name.lower()])()
        msg, done = cmd.begin(ctx)
        if done:
            return cmd, msg, done
        for line in lines:
            msg, done = cmd.feed(line, ctx)
            if done:
                break
        return cmd, msg, done

    def test_units_custom_scale_geometry_scaling_undo_redo_and_save_reload(self):
        ctx = self._make_ctx()
        ctx.model.add_object(self.bridge.make_line((0, 0, 0), (10, 0, 0)), "L1")
        ctx.undo.clear()

        # Invalid custom scales refuse explicitly without mutating the document or recording undo
        cmd = type(self.commands.COMMANDS["units"])()
        cmd.begin(ctx)
        _msg, done = cmd.feed("Custom", ctx)
        self.assertFalse(done)
        for bad in ("0", "-2", "nan", "inf", "1e309", "1e300", "1e-10", "not-a-number"):
            msg, done = cmd.feed(bad, ctx)
            self.assertFalse(done)
            self.assertIn("Units:", msg)
        self.assertEqual(ctx.model.unit_system(), "Millimeters")
        self.assertEqual(ctx.undo.undo_names(), [])

        # Accept valid custom scale (0.5 m/unit = 500 mm/unit) and scale model (10 mm -> 0.02 custom units)
        _msg, done = cmd.feed("0.5", ctx)
        self.assertFalse(done)
        msg, done = cmd.feed("Yes", ctx)
        self.assertTrue(done)
        self.assertIn("CustomUnits (0.5 m/unit)", msg)
        self.assertEqual(ctx.model.unit_system(), "CustomUnits")
        self.assertAlmostEqual(ctx.model.custom_unit_scale(), 0.5, places=12)
        self.assertAlmostEqual(ctx.model.absolute_tolerance(), 0.01 * (1.0 / 500.0), places=12)
        line = list(ctx.model.file.Objects)[0].Geometry
        self.assertAlmostEqual(line.PointAtEnd.X, 0.02, places=9)
        self.assertEqual(ctx.undo.undo_names(), ["Units"])

        # Length conversion helper on CustomUnits model
        factor, unit_label = self.commands._report_unit(ctx, "Millimeter")
        self.assertEqual(unit_label, "millimeters")
        self.assertAlmostEqual(factor, 500.0, places=12)

        # Save and reload preserves CustomUnits and custom scale
        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / "custom_units.3dm")
            self.assertTrue(ctx.model.save(path))
            reloaded = self.model.NarwhalModel.load(path)
            self.assertEqual(reloaded.unit_system(), "CustomUnits")
            self.assertAlmostEqual(reloaded.custom_unit_scale(), 0.5, places=12)
            self.assertAlmostEqual(list(reloaded.file.Objects)[0].Geometry.PointAtEnd.X, 0.02, places=9)

        # One Undo step reverts unit system, custom scale, tolerance, and geometry
        self.assertEqual(ctx.undo_last(), "Units")
        self.assertEqual(ctx.model.unit_system(), "Millimeters")
        self.assertIsNone(ctx.model.custom_unit_scale())
        self.assertAlmostEqual(ctx.model.absolute_tolerance(), 0.01, places=12)
        self.assertAlmostEqual(list(ctx.model.file.Objects)[0].Geometry.PointAtEnd.X, 10.0, places=9)

        # Redo restores CustomUnits, custom scale, and scaled geometry
        self.assertEqual(ctx.redo_last(), "Units")
        self.assertEqual(ctx.model.unit_system(), "CustomUnits")
        self.assertAlmostEqual(ctx.model.custom_unit_scale(), 0.5, places=12)
        self.assertAlmostEqual(list(ctx.model.file.Objects)[0].Geometry.PointAtEnd.X, 0.02, places=9)

        # Corrupt Narwhal3D:CustomUnitScale metadata surfaces a named corrupt-metadata error
        # instead of "no fixed size", while scale=False still allows recovery.
        ctx.model.set_document_user_text(self.model.CUSTOM_UNIT_SCALE_KEY, "corrupt-value")
        with self.assertRaisesRegex(ValueError, "corrupt custom unit scale metadata"):
            ctx.model.custom_unit_scale()
        with self.assertRaisesRegex(ValueError, "corrupt custom unit scale metadata"):
            ctx.model.set_unit_system("Millimeters", scale=True)
        # UnitsCmd surfaces the corrupt-metadata warning and repairs without scaling
        _c_fix, msg_fix, done_fix = self._drive(ctx, "units", ["mm"])
        self.assertTrue(done_fix)
        self.assertIn("corrupt custom unit scale metadata", msg_fix)
        self.assertEqual(ctx.model.unit_system(), "Millimeters")
        self.assertIsNone(ctx.model.custom_unit_scale())

    # Issue #484: 0.004970969538 furlongs per metre is 201.168 m per furlong.
    FURLONG_M = 201.168

    def _furlong_ctx(self):
        """A 201.168 m line and a 10 x 20 x 30 m box, changed to furlongs with scaling."""
        ctx = self._make_ctx()
        ctx.model.set_unit_system("Meters")
        ctx.model.add_object(self.bridge.make_line((0, 0, 0), (201.168, 0, 0)), "L1")
        ctx.model.add_object(self.bridge.make_box((0, 0, 0), (10, 20, 0), 30), "B1")
        ctx.undo.clear()
        _cmd, msg, done = self._drive(
            ctx, "units", ["Name=furlongs", "Custom", "201.168", "Yes"])
        self.assertTrue(done, msg)
        self.assertIn("furlongs (201.168 m/unit)", msg)
        return ctx

    def _line_end(self, model):
        return list(model.file.Objects)[0].Geometry.PointAtEnd.X

    def _fields(self, path):
        """The file's own unit record, from its bytes: not through Narwhal's reader."""
        data = Path(path).read_bytes()
        at = data.index(struct.pack("<I", 0x20008031), data.index(struct.pack("<I", 0x10000015)))
        size, = struct.unpack_from("<q", data, at + 4)
        record = data[at + 12:at + 12 + size]
        self.assertEqual(struct.unpack("<I", record[-4:])[0], zlib.crc32(record[:-4]))
        unit, = struct.unpack_from("<I", record, 4)
        meters, count = struct.unpack_from("<dI", record, 40)
        return unit, meters, record[52:52 + 2 * count].decode("utf-16-le").rstrip("\0")

    def test_named_custom_unit_scales_formats_and_undoes_as_one_step(self):
        ctx = self._furlong_ctx()
        model = ctx.model
        self.assertEqual(model.unit_system(), "CustomUnits")
        self.assertEqual(model.custom_unit_name(), "furlongs")
        self.assertAlmostEqual(self._line_end(model), 1.0, delta=1e-9)
        box = list(model.file.Objects)[1].Geometry.GetBoundingBox()
        for side, meters in ((box.Max.X, 10), (box.Max.Y, 20), (box.Max.Z, 30)):
            self.assertAlmostEqual(side * self.FURLONG_M, meters, places=9)
        self.assertEqual(
            self.commands.LengthCmd._format(ctx, [("L1", self._line_end(model), False)]),
            "Length = 1 furlongs  (L1)")
        self.assertEqual(self.commands._report_unit(ctx, "ModelUnits"), (1.0, "furlongs"))
        factor, label = self.commands._report_unit(ctx, "Meter")
        self.assertEqual(label, "meters")
        self.assertAlmostEqual(factor, self.FURLONG_M, places=9)

        self.assertEqual(ctx.undo.undo_names(), ["Units"])
        self.assertEqual(ctx.undo_last(), "Units")
        self.assertEqual((ctx.model.unit_system(), ctx.model.custom_unit_name()), ("Meters", None))
        self.assertAlmostEqual(self._line_end(ctx.model), 201.168, places=9)
        self.assertEqual(ctx.redo_last(), "Units")
        self.assertEqual(ctx.model.custom_unit_name(), "furlongs")
        self.assertAlmostEqual(self._line_end(ctx.model), 1.0, delta=1e-9)

    def test_units_name_option_refusals_and_rename(self):
        ctx = self._make_ctx()
        cmd = type(self.commands.COMMANDS["units"])()
        cmd.begin(ctx)
        for text, reason in (("Name=   ", "empty"), ("Name=" + "a" * 257, "longer than")):
            msg, done = cmd.feed(text, ctx)
            self.assertFalse(done)
            self.assertIn(reason, msg)
        cmd.feed("Name=furlongs", ctx)
        msg, done = cmd.feed("Millimeters", ctx)
        self.assertFalse(done)
        self.assertIn("only valid with CustomUnits", msg)
        self.assertEqual(ctx.undo.undo_names(), [])
        self.assertIsNone(ctx.model.custom_unit_name())

        ctx = self._furlong_ctx()
        _cmd, msg, done = self._drive(ctx, "units", ["Name=rods", "", ""])   # keep unit and scale
        self.assertTrue(done, msg)
        self.assertEqual(ctx.model.custom_unit_name(), "rods")
        self.assertAlmostEqual(self._line_end(ctx.model), 1.0, delta=1e-9)
        _cmd, _msg, done = self._drive(ctx, "units", ["Custom", "100", "No"])   # name is kept
        self.assertTrue(done)
        self.assertEqual(ctx.model.custom_unit_name(), "rods")
        _cmd, _msg, done = self._drive(ctx, "units", ["mm", "No"])
        self.assertTrue(done)
        self.assertIsNone(ctx.model.custom_unit_name())
        self.assertEqual(ctx.undo.undo_names(), ["Units"] * 4)

    def test_saved_file_declares_the_custom_unit_natively(self):
        ctx = self._furlong_ctx()
        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / "furlongs.3dm")
            self.assertTrue(ctx.model.save(path))
            self.assertEqual([w for w in ctx.model.last_save_warnings if "custom unit" in w], [])
            self.assertEqual(self._fields(path), (11, self.FURLONG_M, "furlongs"))
            reloaded = self.model.NarwhalModel.load(path)
            self.assertEqual(reloaded.custom_unit_name(), "furlongs")
            self.assertEqual(reloaded.custom_unit_scale(), self.FURLONG_M)
            self.assertAlmostEqual(self._line_end(reloaded), 1.0, delta=1e-9)

            # rhino3dm reads the fields and writes them back, so the file is well formed.
            again = str(Path(tmp) / "again.3dm")
            self.assertTrue(r3.File3dm.Read(path).Write(again, 8))
            self.assertEqual(self._fields(again), (11, self.FURLONG_M, "furlongs"))

            # Another application changed the unit: its fields win over our older metadata.
            native_document.write_custom_units(path, 0.5, "strides")
            changed = self.model.NarwhalModel.load(path)
            self.assertEqual((changed.custom_unit_scale(), changed.custom_unit_name()),
                             (0.5, "strides"))

            # Export writes them too.
            export = _load_pkg_module("export_commands", "narwhal3d/export_commands.py")
            target = str(Path(tmp) / "exported.3dm")
            export._export_3dm(ctx.model, list(ctx.model.file.Objects), target)
            self.assertEqual(self._fields(target), (11, self.FURLONG_M, "furlongs"))

    def test_files_saved_before_the_unit_fields_keep_their_scale(self):
        ctx = self._make_ctx()
        ctx.model.set_unit_system("CustomUnits", meters_per_custom=0.5)
        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / "legacy.3dm")
            self.assertTrue(ctx.model.file.Write(path, 8))       # rhino3dm alone, as before #484
            self.assertEqual(self._fields(path), (11, 1.0, "custom units"))  # its placeholder
            legacy = self.model.NarwhalModel.load(path)
            self.assertEqual((legacy.custom_unit_scale(), legacy.custom_unit_name()), (0.5, None))
            self.assertTrue(legacy.save(path))
            self.assertEqual(self._fields(path), (11, 0.5, ""))  # the next save migrates it

    def test_a_failed_unit_write_is_reported_and_loses_nothing(self):
        ctx = self._furlong_ctx()
        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / "warned.3dm")
            with patch.object(native_document, "write_custom_units",
                              side_effect=native_document.DocumentCoreError("missing tool")):
                self.assertTrue(ctx.model.save(path))
            self.assertIn("missing tool", " ".join(ctx.model.last_save_warnings))
            reloaded = self.model.NarwhalModel.load(path)
            self.assertEqual((reloaded.custom_unit_scale(), reloaded.custom_unit_name()),
                             (self.FURLONG_M, "furlongs"))

    def test_layer_state_import_merge_collision_refusal_undo_redo_and_save_reload(self):
        # Build source .3dm containing two saved layer states ("Base", "Draft")
        # plus an extra "Doors" layer that does not exist in the target document.
        src_ctx = self._make_ctx()
        src_ctx.model.add_layer("Walls", (255, 0, 0))
        src_ctx.model.add_layer("Doors", (0, 0, 255))
        self._drive(src_ctx, "layerstatemanager", ["Save", "Base"])
        src_ctx.model.set_layer_visible(1, False)
        src_ctx.model.set_layer_locked(1, True)
        self._drive(src_ctx, "layerstatemanager", ["Save", "Draft"])
        src_walls_id = str(src_ctx.model.file.Layers[1].Id)
        # Restore "Base" on real NarwhalModel (layer_records() includes ParentLayerId)
        _c, msg_res, done_res = self._drive(src_ctx, "layerstatemanager", ["Restore", "Base"])
        self.assertTrue(done_res)
        self.assertIn("Restored layer state", msg_res)
        self.assertTrue(src_ctx.model.file.Layers[1].Visible)
        self.assertFalse(src_ctx.model.file.Layers[1].Locked)

        dest_ctx = self._make_ctx()
        dest_ctx.model.add_layer("Walls", (255, 0, 0))
        dest_ctx.model.add_layer("DestOnly", (0, 255, 0))
        dest_walls_id = str(dest_ctx.model.file.Layers[1].Id)
        self.assertNotEqual(src_walls_id, dest_walls_id)
        self._drive(dest_ctx, "layerstatemanager", ["Save", "Base"])
        dest_layers_before = dest_ctx.model.layer_records()
        dest_base_before = dest_ctx.model.layer_state_manager.restore("Base")
        dest_ctx.undo.clear()

        with tempfile.TemporaryDirectory() as tmp:
            src_path = str(Path(tmp) / "source_states.3dm")
            empty_path = str(Path(tmp) / "no_states.3dm")
            missing_path = str(Path(tmp) / "missing.3dm")
            self.assertTrue(src_ctx.model.save(src_path))
            bare = self.model.NarwhalModel()
            self.assertTrue(bare.save(empty_path))

            # Missing file and .3dm without layer states refuse explicitly with zero undo steps
            _c, msg_miss, done_miss = self._drive(
                dest_ctx, "layerstatemanager", ["Import", missing_path]
            )
            self.assertTrue(done_miss)
            self.assertIn("could not read", msg_miss)

            _c, msg_empty, done_empty = self._drive(
                dest_ctx, "layerstatemanager", ["Import", empty_path]
            )
            self.assertTrue(done_empty)
            self.assertIn("other applications cannot be read yet", msg_empty)
            self.assertIn("#68", msg_empty)
            self.assertEqual(dest_ctx.undo.undo_names(), [])

            # Import from source .3dm: "Base" collides (kept), "Draft" merges cleanly,
            # and unmatched layer "Doors" is listed explicitly in the Import result message.
            _c, msg_imp, done_imp = self._drive(
                dest_ctx, "layerstatemanager", ["Import", src_path]
            )
            self.assertTrue(done_imp)
            self.assertIn("Imported 1 layer state(s)", msg_imp)
            self.assertIn("Draft", msg_imp)
            self.assertIn("Base", msg_imp)
            self.assertIn("unmatched layer", msg_imp.lower())
            self.assertIn("Doors", msg_imp)
            self.assertEqual(dest_ctx.model.layer_state_manager.list(), ["Base", "Draft"])
            self.assertEqual(dest_ctx.model.layer_state_manager.restore("Base"), dest_base_before)
            # Current live layers were NOT altered by Import
            self.assertEqual(dest_ctx.model.layer_records(), dest_layers_before)
            self.assertEqual(dest_ctx.undo.undo_names(), ["LayerStateManager"])

            # All-colliding re-import makes zero changes and records zero extra undo steps
            _c, msg_reimp, done_reimp = self._drive(
                dest_ctx, "layerstatemanager", ["Import", src_path]
            )
            self.assertTrue(done_reimp)
            self.assertIn("no layer states imported", msg_reimp)
            self.assertEqual(dest_ctx.undo.undo_names(), ["LayerStateManager"])

            # Save and reload preserves imported layer states
            dest_path = str(Path(tmp) / "dest_saved.3dm")
            self.assertTrue(dest_ctx.model.save(dest_path))
            reloaded = self.model.NarwhalModel.load(dest_path)
            self.assertEqual(reloaded.layer_state_manager.list(), ["Base", "Draft"])

        # Restoring the imported "Draft" state MUST actually change target document's
        # Walls visible/locked flags despite different source vs target layer UUIDs!
        self.assertTrue(dest_ctx.model.file.Layers[1].Visible)
        self.assertFalse(dest_ctx.model.file.Layers[1].Locked)
        _c, msg_restore_imp, done_restore_imp = self._drive(
            dest_ctx, "layerstatemanager", ["Restore", "Draft"]
        )
        self.assertTrue(done_restore_imp)
        self.assertIn("Restored layer state", msg_restore_imp)
        self.assertFalse(dest_ctx.model.file.Layers[1].Visible)
        self.assertTrue(dest_ctx.model.file.Layers[1].Locked)
        # DestOnly layer remains untouched
        self.assertTrue(dest_ctx.model.file.Layers[2].Visible)
        self.assertFalse(dest_ctx.model.file.Layers[2].Locked)

        # Undo restores live layers before Restore, then second Undo reverts Import
        self.assertEqual(dest_ctx.undo_last(), "LayerStateManager")
        self.assertTrue(dest_ctx.model.file.Layers[1].Visible)
        self.assertFalse(dest_ctx.model.file.Layers[1].Locked)
        self.assertEqual(dest_ctx.undo_last(), "LayerStateManager")
        self.assertEqual(dest_ctx.model.layer_state_manager.list(), ["Base"])
        self.assertEqual(dest_ctx.redo_last(), "LayerStateManager")
        self.assertEqual(dest_ctx.model.layer_state_manager.list(), ["Base", "Draft"])

    def test_layer_state_import_atomic_ambiguity_refusal_and_full_path_host(self):
        # Target document has two child layers sharing the leaf name "Walls":
        # Arch::Walls and Struct::Walls. Set ParentLayerId BEFORE Layers.Add so
        # rhino3dm does not rename the second root-level "Walls" to "Walls 02".
        def _add_child_layer(model, name, parent_id):
            layer = r3.Layer()
            layer.Name = name
            layer.ParentLayerId = parent_id
            return model.file.Layers.Add(layer)

        dest_ctx = self._make_ctx()
        arch_idx = dest_ctx.model.add_layer("Arch")
        struct_idx = dest_ctx.model.add_layer("Struct")
        arch_walls_idx = _add_child_layer(
            dest_ctx.model, "Walls", dest_ctx.model.file.Layers[arch_idx].Id
        )
        struct_walls_idx = _add_child_layer(
            dest_ctx.model, "Walls", dest_ctx.model.file.Layers[struct_idx].Id
        )
        self.assertEqual(dest_ctx.model.file.Layers[arch_walls_idx].Name, "Walls")
        self.assertEqual(dest_ctx.model.file.Layers[struct_walls_idx].Name, "Walls")
        dest_ctx.undo.clear()

        # Source .3dm has 2 states: 1st ("OnlyDefault") is clean, 2nd ("AmbWalls") has top-level "Walls"
        src_amb = self._make_ctx()
        self._drive(src_amb, "layerstatemanager", ["Save", "OnlyDefault"])
        src_amb.model.add_layer("Walls")
        src_amb.model.set_layer_visible(1, False)
        self._drive(src_amb, "layerstatemanager", ["Save", "AmbWalls"])

        # Source .3dm with matching hierarchy Arch::Walls disambiguates cleanly by full path
        src_hier = self._make_ctx()
        s_arch = src_hier.model.add_layer("Arch")
        s_walls = _add_child_layer(
            src_hier.model, "Walls", src_hier.model.file.Layers[s_arch].Id
        )
        self.assertEqual(src_hier.model.file.Layers[s_walls].Name, "Walls")
        src_hier.model.set_layer_visible(s_walls, False)
        src_hier.model.set_layer_locked(s_walls, True)
        self._drive(src_hier, "layerstatemanager", ["Save", "ArchHidden"])

        with tempfile.TemporaryDirectory() as tmp:
            # Filename deliberately does NOT contain the word "ambiguous".
            amb_path = str(Path(tmp) / "leaf_walls_state.3dm")
            hier_path = str(Path(tmp) / "hierarchical.3dm")
            self.assertTrue(src_amb.model.save(amb_path))
            self.assertTrue(src_hier.model.save(hier_path))

            # Importing leaf_walls_state.3dm refuses 2nd state and adds ZERO states (not even OnlyDefault)
            _c, msg_amb, done_amb = self._drive(
                dest_ctx, "layerstatemanager", ["Import", amb_path]
            )
            self.assertTrue(done_amb)
            self.assertIn("ambiguous layer match", msg_amb.lower())
            self.assertIn("Walls", msg_amb)
            self.assertEqual(dest_ctx.model.layer_state_manager.list(), [])
            self.assertEqual(dest_ctx.undo.undo_names(), [])

            # Importing hierarchical.3dm matches Arch::Walls unambiguously and restoring changes only Arch::Walls
            _c, msg_hier, done_hier = self._drive(
                dest_ctx, "layerstatemanager", ["Import", hier_path]
            )
            self.assertTrue(done_hier)
            self.assertIn("Imported 1 layer state(s)", msg_hier)
            _c, msg_res, done_res = self._drive(
                dest_ctx, "layerstatemanager", ["Restore", "ArchHidden"]
            )
            self.assertTrue(done_res)
            self.assertIn("Restored layer state", msg_res)
            self.assertFalse(dest_ctx.model.file.Layers[arch_walls_idx].Visible)
            self.assertTrue(dest_ctx.model.file.Layers[arch_walls_idx].Locked)
            self.assertTrue(dest_ctx.model.file.Layers[struct_walls_idx].Visible)
            self.assertFalse(dest_ctx.model.file.Layers[struct_walls_idx].Locked)


if __name__ == "__main__":
    unittest.main(verbosity=2)
