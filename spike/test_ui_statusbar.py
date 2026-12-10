#!/usr/bin/env python3
"""Focused native UI-core status-bar ABI, parity, and fail-closed adapter suite (#370).

Run:
  NARWHAL_UI_CORE_LIBRARY=<path/to/libnarwhal_ui_core> python3 -B spike/test_ui_statusbar.py
"""
from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]


def _load_statusbar():
    spec = importlib.util.spec_from_file_location(
        "narwhal_statusbar_test", ROOT / "narwhal3d" / "statusbar.py"
    )
    mod = importlib.util.module_from_spec(spec)
    sys.modules["narwhal_statusbar_test"] = mod
    spec.loader.exec_module(mod)
    return mod


sbar = _load_statusbar()


class StatusbarNativeAdapterTests(unittest.TestCase):
    def test_hand_derived_coordinates_and_unit_systems(self):
        # Hand-derived expected strings for padded and compact coordinate cells.
        self.assertEqual(sbar.coordinate_placeholder(), "x -          y -          z -         ")
        self.assertEqual(len(sbar.coordinate_placeholder()), 38)
        self.assertEqual(
            sbar.render("coordinates", {"coordinates": (25.075, -12.5, 0.0)}),
            "x 25.075     y -12.500    z 0.000     ",
        )
        self.assertEqual(
            sbar.render("coordinates", {"coordinates": (-12345.678, 987654.321, -0.001)}),
            "x -12345.678 y 987654.321 z -0.001    ",
        )
        self.assertEqual(sbar.compact_coordinates(None), "x -  y -  z -")
        self.assertEqual(
            sbar.compact_coordinates((25.075, -12.5, 0.0)),
            "x 25.075  y -12.500  z 0.000",
        )
        self.assertEqual(
            sbar.compact_coordinates({"x": -12345.678, "y": 987654.321, "z": -0.001}),
            "x -12345.678  y 987654.321  z -0.001",
        )

        # Three unit systems + CPlane/World toggle across all 15 panes.
        for unit, mode, coords in [
            ("Millimeters", "CPlane", (-12.5, 25.075, -0.001)),
            ("Inches", "World", (-12345.678, 987654.321, 0.0)),
            ("Meters", "CPlane", None),
        ]:
            state = {
                "cplane": mode,
                "coordinates": coords,
                "units": unit,
                "layer": "Default",
                "grid_snap": True,
                "ortho": False,
                "gumball": {"on": True, "alignment": "CPlane"},
                "auto_cplane": {"on": False, "alignment": "Object"},
                "tolerance": "Absolute Tolerance: 0.001",
            }
            self.assertEqual(sbar.render("cplane", state), mode)
            self.assertEqual(sbar.render("units", state), unit)
            self.assertEqual(sbar.render("gumball", state), "Gumball (CPlane)")
            self.assertEqual(sbar.render("auto_cplane", state), "Auto CPlane (Object)")
            self.assertTrue(sbar.is_active("grid_snap", state))
            self.assertFalse(sbar.is_active("ortho", state))
            self.assertTrue(sbar.is_active("gumball", state))
            self.assertFalse(sbar.is_active("auto_cplane", state))

    def test_frozen_parity_fixture_via_python_adapter(self):
        golden = json.loads(
            (ROOT / "native/ui_core/tests/data/statusbar370_golden.json").read_text("utf-8")
        )
        self.assertEqual(sbar.COORD_FIELD_WIDTH, golden["coord_field_width"])
        self.assertEqual(list(sbar.ALIGNMENTS), golden["alignments"])
        self.assertEqual(sbar.coordinate_placeholder(), golden["coordinate_placeholder"])
        for case in golden["compact_coordinates"]:
            val = None if case["input"] is None else tuple(case["input"])
            self.assertEqual(sbar.compact_coordinates(val), case["output"])
        for sc in golden["scenarios"]:
            for pid, want in sc["rendered"].items():
                self.assertEqual(sbar.render(pid, sc["state"]), want)
                self.assertEqual(sbar.is_active(pid, sc["state"]), sc["active"][pid])

    def test_click_right_click_context_and_selectors(self):
        # Passive readout returns none; clickable panes return their action.
        self.assertEqual(sbar.decide_click("coordinates")["action"], "none")
        self.assertEqual(sbar.decide_click("ortho")["action"], "toggle_ortho")
        self.assertEqual(sbar.decide_click("grid_snap")["action"], "toggle_grid_snap")
        self.assertEqual(sbar.decide_click("gumball")["action"], "toggle_gumball")
        self.assertEqual(sbar.decide_click("cplane")["action"], "toggle_cplane")
        self.assertEqual(
            sbar.decide_click("units"),
            {"ok": True, "action": "call_menu", "menu_name": "NARWHAL_MT_status_units", "message": None},
        )
        self.assertEqual(
            sbar.decide_click("tolerance"),
            {"ok": True, "action": "call_menu", "menu_name": "NARWHAL_MT_status_tolerance", "message": None},
        )
        self.assertEqual(
            sbar.decide_click("osnap", osnap_has_session=False)["message"],
            "Osnap: no viewport session",
        )
        self.assertEqual(
            sbar.decide_click("osnap", osnap_has_session=True, osnap_panel_visible=False)["action"],
            "show_osnap_panel",
        )
        self.assertEqual(
            sbar.decide_click("osnap", osnap_has_session=True, osnap_panel_visible=True)["action"],
            "toggle_osnap_disabled",
        )
        self.assertIn("Default", sbar.decide_click("layer", layer_name="Default")["message"])
        for pid in sbar.STATUSBAR_UNIMPLEMENTED:
            dec = sbar.decide_click(pid)
            self.assertEqual(dec["action"], "message")
            self.assertTrue(dec["message"].endswith(" is not implemented yet"))
        with self.assertRaises(KeyError):
            sbar.decide_click("nosuchpane")

        # Right-click & context menu.
        self.assertEqual(sbar.decide_right_click("coordinates")["action"], "none")
        self.assertEqual(sbar.decide_right_click("gumball")["menu_name"], "NARWHAL_MT_gumball")
        self.assertIn("Ortho", sbar.decide_right_click("ortho")["message"])
        self.assertEqual(sbar.decide_context_menu("gumball")["action"], "inline_gumball_menu")
        self.assertEqual(sbar.decide_context_menu("coordinates")["action"], "none")
        self.assertEqual(sbar.decide_context_menu("ortho")["label"], "Ortho menu: not implemented yet")

        # Layer, units, tolerance, and layout cells.
        self.assertEqual(sbar.resolve_layer_name(["Default", "Layer 01"], [1]), "Layer 01")
        self.assertEqual(sbar.resolve_layer_name(["Default", "Layer 01"], [0, 1]), "varies")
        self.assertEqual(sbar.resolve_layer_name([], []), None)
        self.assertEqual(
            sbar.decide_choose_units("Inches", False, "Millimeters")["action"], "feed_units"
        )
        self.assertEqual(
            sbar.decide_choose_units("Furlongs", False, "Millimeters")["message"],
            "Unknown document unit",
        )
        self.assertEqual(
            sbar.decide_choose_tolerance("0.001", False)["command_arg"],
            "AbsoluteTolerance=0.001",
        )
        for bad_tol in (float("nan"), float("inf"), float("-inf"), -0.01, 0.0, True, None, "abc"):
            res = sbar.decide_choose_tolerance(bad_tol, False)
            self.assertEqual(res["action"], "message", f"expected rejection for {bad_tol!r}")
            self.assertEqual(
                res["message"],
                "Absolute tolerance must be a finite positive number",
            )
        self.assertEqual(
            sbar.format_tolerance(0.001),
            {"ok": True, "readout": "Absolute Tolerance: 0.001", "log": "Absolute tolerance: 0.001"},
        )
        cells = sbar.layout_cells({"units": "Inches", "ortho": True}, 242.0, 0.42)
        self.assertEqual(len(cells), 15)
        self.assertEqual(cells[1]["ui_units_x"], 242.0 / 20.0)
        self.assertEqual(cells[2]["text"], "Inches  \u25be")
        self.assertTrue(cells[5]["depress"])

    def test_missing_library_fails_closed_with_named_error(self):
        probe = (
            "import importlib.util, pathlib\n"
            f"spec = importlib.util.spec_from_file_location('sb', {str(ROOT / 'narwhal3d' / 'statusbar.py')!r})\n"
            "mod = importlib.util.module_from_spec(spec)\n"
            "spec.loader.exec_module(mod)\n"
        )
        for bad_val in ("", str(ROOT / "nonexistent_narwhal_ui_core.so")):
            env = dict(os.environ)
            env["NARWHAL_UI_CORE_LIBRARY"] = bad_val
            proc = subprocess.run(
                [sys.executable, "-B", "-c", probe],
                cwd=str(ROOT),
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc.returncode, 0, f"expected fail-closed for {bad_val!r}")
            self.assertIn("RuntimeError", proc.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
