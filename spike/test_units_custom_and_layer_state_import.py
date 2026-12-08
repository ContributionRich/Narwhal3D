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
        for meters in (0.25, 1.0, 0.001, 2.54, 1e-6, 1e4):
            before = native_uls._native_calls
            validated, scale_mm = native_uls.validate_custom_unit_scale(meters)
            self.assertEqual(native_uls._native_calls, before + 1)
            self.assertEqual(validated, float(meters))
            self.assertAlmostEqual(scale_mm, meters * 1000.0, places=12)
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

    def test_custom_unit_scale_refuses_invalid_values(self):
        for bad in (0, 0.0, -0.0, -1.5, math.nan, math.inf, -math.inf, 1e308, True, False, "bad", "nan", "inf", None):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    native_uls.validate_custom_unit_scale(bad)
                with self.assertRaises(ValueError):
                    units.validate_custom_scale(bad)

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
        self.assertEqual(report, {"added": ("Draft", "Print"), "skipped": (" base ",)})
        self.assertEqual(mgr.list(), ["Base", "Draft", "Print"])
        # Existing "Base" was NOT overwritten
        self.assertEqual(mgr.restore("Base"), base_rec)
        self.assertEqual(mgr.restore("Draft")[0]["Visible"], False)
        self.assertEqual(mgr.restore("Print")[0]["Locked"], True)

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

        # Custom scale C ABI leaves sentinel untouched on refusal and writes on OK.
        box = native_uls._sentinel_f64()
        self.assertEqual(scale_fn(-1.0, ctypes.byref(box)), 2)
        self.assertTrue(native_uls._untouched_f64(box))
        self.assertEqual(scale_fn(0.25, ctypes.byref(box)), 0)
        self.assertEqual(box.value, 250.0)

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
            native_uls, "_binding", return_value=(corrupt_scale_write, None, None)
        ):
            with self.assertRaisesRegex(
                native_uls.NativeUnitsLayerStatesError, "wrote output on refusal"
            ):
                native_uls.validate_custom_unit_scale(-1.0)

        def corrupt_plan_len(_eb, _el, _ib, _il, _ob, _oc, out_len_ptr):
            ctypes.cast(out_len_ptr, ctypes.POINTER(ctypes.c_size_t))[0] = 99
            return 0

        with patch.object(
            native_uls, "_binding", return_value=(None, None, corrupt_plan_len)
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
            ("isolate_state", "narwhal3d/isolate_state.py"),
            ("selection_state", "narwhal3d/selection_state.py"),
            ("user_text", "narwhal3d/user_text.py"),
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
        for bad in ("0", "-2", "nan", "inf", "not-a-number"):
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
        self.assertIn("CustomUnits", msg)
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

    def test_layer_state_import_merge_collision_refusal_undo_redo_and_save_reload(self):
        # Build source .3dm containing two saved layer states ("Base", "Draft")
        src_ctx = self._make_ctx()
        src_ctx.model.add_layer("Walls", (255, 0, 0))
        self._drive(src_ctx, "layerstatemanager", ["Save", "Base"])
        src_ctx.model.set_layer_visible(1, False)
        self._drive(src_ctx, "layerstatemanager", ["Save", "Draft"])
        # Restore "Base" on real NarwhalModel (layer_records() includes ParentLayerId)
        _c, msg_res, done_res = self._drive(src_ctx, "layerstatemanager", ["Restore", "Base"])
        self.assertTrue(done_res)
        self.assertIn("Restored layer state", msg_res)
        self.assertTrue(src_ctx.model.file.Layers[1].Visible)

        dest_ctx = self._make_ctx()
        dest_ctx.model.add_layer("DestOnly", (0, 255, 0))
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
            self.assertIn("no saved layer states", msg_empty)
            self.assertEqual(dest_ctx.undo.undo_names(), [])

            # Import from source .3dm: "Base" collides (kept), "Draft" merges cleanly
            _c, msg_imp, done_imp = self._drive(
                dest_ctx, "layerstatemanager", ["Import", src_path]
            )
            self.assertTrue(done_imp)
            self.assertIn("Imported 1 layer state(s)", msg_imp)
            self.assertIn("Draft", msg_imp)
            self.assertIn("Base", msg_imp)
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

        # One Undo step reverts the import; Redo restores it
        self.assertEqual(dest_ctx.undo_last(), "LayerStateManager")
        self.assertEqual(dest_ctx.model.layer_state_manager.list(), ["Base"])
        self.assertEqual(dest_ctx.redo_last(), "LayerStateManager")
        self.assertEqual(dest_ctx.model.layer_state_manager.list(), ["Base", "Draft"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
