#!/usr/bin/env python3
"""Focused native UI-core status-bar ABI, parity, and fail-closed adapter suite (#370).

Run:
  NARWHAL_UI_CORE_LIBRARY=<path/to/libnarwhal_ui_core> python3 -B spike/test_ui_statusbar.py
"""
from __future__ import annotations

import ast
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import types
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

    def test_render_pane_info_and_screenshot_state_deepcopy(self):
        state = {
            "ortho": True,
            "grid_snap": False,
            "gumball": {"on": True, "alignment": "World"},
        }
        self.assertEqual(sbar.render_pane_info("ortho", state), ("Ortho", True))
        self.assertEqual(sbar.render_pane_info("grid_snap", state), ("Grid Snap", False))
        self.assertEqual(sbar.render_pane_info("gumball", state), ("Gumball (World)", True))
        with self.assertRaises(KeyError):
            sbar.render_pane_info("nosuchpane", state)

        snap1 = sbar.screenshot_state()
        snap1["gumball"]["on"] = False
        snap1["gumball"]["alignment"] = "Object"
        snap2 = sbar.screenshot_state()
        self.assertTrue(snap2["gumball"]["on"])
        self.assertEqual(snap2["gumball"]["alignment"], "CPlane")

    def test_host_click_toggles_ortho_grid_snap_and_gumball(self):
        # Execute the real statusbar_click function from narwhal3d/ui.py against
        # the real native ui_core library with stateful host toggle callbacks.
        ui_src = (ROOT / "narwhal3d" / "ui.py").read_text("utf-8")
        tree = ast.parse(ui_src)
        click_node = next(
            n for n in tree.body
            if isinstance(n, ast.FunctionDef) and n.name == "statusbar_click"
        )
        host = {"ortho": False, "grid_snap": False, "gumball": False}

        def toggle_ortho():
            host["ortho"] = not host["ortho"]
            return f"Ortho is {'on' if host['ortho'] else 'off'}"

        def toggle_grid_snap():
            host["grid_snap"] = not host["grid_snap"]
            return f"Grid Snap is {'on' if host['grid_snap'] else 'off'}"

        def set_gumball(on):
            host["gumball"] = bool(on)
            return host["gumball"]

        ns = {
            "sbar": sbar,
            "bpy": types.SimpleNamespace(app=types.SimpleNamespace(background=True)),
            "_statusbar_cplane_mode": True,
            "snap_settings": lambda: None,
            "_statusbar_layer_name": lambda: "Default",
            "osnap_panel_visible": lambda: False,
            "toggle_ortho": toggle_ortho,
            "toggle_grid_snap": toggle_grid_snap,
            "gumball_enabled": lambda: host["gumball"],
            "set_gumball": set_gumball,
        }
        exec(compile(ast.Module(body=[click_node], type_ignores=[]), "ui.py", "exec"), ns)
        statusbar_click = ns["statusbar_click"]

        # Ortho: False -> True -> False
        self.assertEqual(statusbar_click("ortho"), "Ortho is on")
        self.assertTrue(host["ortho"])
        self.assertEqual(sbar.render_pane_info("ortho", {"ortho": host["ortho"]}), ("Ortho", True))
        self.assertEqual(statusbar_click("ortho"), "Ortho is off")
        self.assertFalse(host["ortho"])
        self.assertEqual(sbar.render_pane_info("ortho", {"ortho": host["ortho"]}), ("Ortho", False))

        # Grid Snap: False -> True -> False
        self.assertEqual(statusbar_click("grid_snap"), "Grid Snap is on")
        self.assertTrue(host["grid_snap"])
        self.assertEqual(
            sbar.render_pane_info("grid_snap", {"grid_snap": host["grid_snap"]}),
            ("Grid Snap", True),
        )
        self.assertEqual(statusbar_click("grid_snap"), "Grid Snap is off")
        self.assertFalse(host["grid_snap"])

        # Gumball: False -> True -> False
        self.assertEqual(statusbar_click("gumball"), "Gumball is on")
        self.assertTrue(host["gumball"])
        gb_state = {"gumball": {"on": host["gumball"], "alignment": "CPlane"}}
        self.assertEqual(sbar.render_pane_info("gumball", gb_state), ("Gumball (CPlane)", True))
        cells = sbar.layout_cells(gb_state, 242.0, 0.42)
        gb_cell = next(c for c in cells if c["id"] == "gumball")
        self.assertTrue(gb_cell["depress"])
        self.assertEqual(statusbar_click("gumball"), "Gumball is off")
        self.assertFalse(host["gumball"])

        # CPlane readout toggle: CPlane -> World -> CPlane
        self.assertEqual(statusbar_click("cplane"), "Coordinate readout: World")
        self.assertFalse(ns["_statusbar_cplane_mode"])
        self.assertEqual(statusbar_click("cplane"), "Coordinate readout: CPlane")
        self.assertTrue(ns["_statusbar_cplane_mode"])

    def test_lazy_import_and_missing_library_fails_closed_with_named_error(self):
        import_only = (
            "import importlib.util\n"
            f"spec = importlib.util.spec_from_file_location('sb', {str(ROOT / 'narwhal3d' / 'statusbar.py')!r})\n"
            "mod = importlib.util.module_from_spec(spec)\n"
            "spec.loader.exec_module(mod)\n"
            "assert mod._MODEL is None\n"
        )
        use_probe = import_only + "mod.panes()\n"
        for bad_val in ("", str(ROOT / "nonexistent_narwhal_ui_core.so")):
            env = dict(os.environ)
            env["NARWHAL_UI_CORE_LIBRARY"] = bad_val
            imp = subprocess.run(
                [sys.executable, "-B", "-c", import_only],
                cwd=str(ROOT),
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(
                imp.returncode, 0,
                f"lazy import must not crash for {bad_val!r}: {imp.stderr}",
            )
            proc = subprocess.run(
                [sys.executable, "-B", "-c", use_probe],
                cwd=str(ROOT),
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc.returncode, 0, f"expected fail-closed on first use for {bad_val!r}")
            self.assertIn("RuntimeError", proc.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
