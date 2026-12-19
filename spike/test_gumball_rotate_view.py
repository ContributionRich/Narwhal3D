"""Focused tests for Gumball menu: Rotate View Around Gumball (#512).

Exercises the Rust orbit-pivot policy & turntable orbit ABI through the thin ctypes
adapter (`narwhal3d/native_orbit_pivot.py`), the Gumball menu metadata, preference
persistence, and the `ui.py` menu/navigation wiring without requiring Blender GUI.
"""
from __future__ import annotations

import importlib
import math
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "_gumball_rotate_view_test_app"
if PACKAGE not in sys.modules:
    pkg = types.ModuleType(PACKAGE)
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules[PACKAGE] = pkg

gumball = importlib.import_module(PACKAGE + ".gumball")
native_orbit_pivot = importlib.import_module(PACKAGE + ".native_orbit_pivot")
prefs = importlib.import_module(PACKAGE + ".preferences")


class GumballRotateViewTests(unittest.TestCase):
    def test_menu_entry_is_implemented_and_default_is_off(self):
        entry = gumball.menu_entry("rotate_view_around")
        self.assertEqual(entry, ("Rotate View Around Gumball", "rotate_view_around", True))
        self.assertTrue(gumball.menu_is_implemented("rotate_view_around"))
        self.assertFalse(gumball.DEFAULT_ROTATE_VIEW_AROUND)

    def test_toggle_on_gumball_visible_ctypes_round_trip(self):
        gumball_origin = (10.0, 0.0, 0.0)
        loc0 = (0.0, 0.0, 0.0)
        q0 = (0.8365163037378079, 0.4829629131445341, 0.12940952255126034, 0.22414386804201336)

        use_gumball, pivot = native_orbit_pivot.resolve_orbit_pivot(
            True, True, gumball_origin, loc0)
        self.assertTrue(use_gumball)
        self.assertEqual(pivot, gumball_origin)

        loc1, q1 = native_orbit_pivot.orbit_around_pivot(loc0, q0, pivot, 80.0, -35.0)
        self.assertEqual(len(loc1), 3)
        self.assertEqual(len(q1), 4)
        self.assertTrue(all(math.isfinite(v) for v in (*loc1, *q1)))
        self.assertNotEqual(loc1, loc0)
        self.assertNotEqual(q1, q0)

    def test_toggle_on_gumball_hidden_uses_view_center(self):
        loc0 = (2.0, -3.0, 4.0)
        use_gumball, pivot = native_orbit_pivot.resolve_orbit_pivot(
            True, False, (10.0, 0.0, 0.0), loc0)
        self.assertFalse(use_gumball)
        self.assertEqual(pivot, loc0)

    def test_toggle_off_always_uses_view_center(self):
        loc0 = (1.5, 2.5, -3.5)
        for visible in (True, False):
            with self.subTest(visible=visible):
                use_gumball, pivot = native_orbit_pivot.resolve_orbit_pivot(
                    False, visible, (10.0, 0.0, 0.0), loc0)
                self.assertFalse(use_gumball)
                self.assertEqual(pivot, loc0)

    def test_refuses_invalid_inputs_and_wrong_abi(self):
        with self.assertRaises(native_orbit_pivot.OrbitPivotNativeError):
            native_orbit_pivot.resolve_orbit_pivot(True, True, (math.nan, 0.0, 0.0), (0.0, 0.0, 0.0))
        with self.assertRaises(native_orbit_pivot.OrbitPivotNativeError):
            native_orbit_pivot.orbit_around_pivot((0.0, 0.0, 0.0), (0.0, 0.0, 0.0, 0.0), (10.0, 0.0, 0.0), 10.0, 0.0)
        with self.assertRaises(native_orbit_pivot.OrbitPivotNativeError):
            native_orbit_pivot.orbit_around_pivot((0.0, 0.0, 0.0), (1.0, 0.0, 0.0, 0.0), (10.0, 0.0, 0.0), 10.0, 0.0, 0.0)

        bad_lib = types.SimpleNamespace(narwhal_ui_orbit_pivot_abi=lambda: 99)
        with patch.object(native_orbit_pivot, "_bound", None), \
             patch.object(native_orbit_pivot._editor, "library", return_value=bad_lib):
            with self.assertRaises(native_orbit_pivot.OrbitPivotNativeError):
                native_orbit_pivot.library()

    def test_preference_persists_round_trip(self):
        with tempfile.TemporaryDirectory(prefix="narwhal_rot_gumball_") as tmp:
            settings_file = Path(tmp) / "preferences.json"
            base_env = {"NARWHAL3D_SETTINGS_FILE": str(settings_file)}
            for env_key in ("NARWHAL_APPLICATION_CORE", "NARWHAL_UI_CORE_LIBRARY"):
                if env_key in os.environ:
                    base_env[env_key] = os.environ[env_key]
            with patch.dict(os.environ, base_env, clear=True):
                prefs.reset_cache()
                try:
                    self.assertFalse(prefs.get("gumball_rotate_view_around"))
                    prefs.update({"gumball_rotate_view_around": True})
                    prefs.reset_cache()
                    self.assertTrue(prefs.get("gumball_rotate_view_around"))
                    prefs.update({"gumball_rotate_view_around": False})
                    prefs.reset_cache()
                    self.assertFalse(prefs.get("gumball_rotate_view_around"))
                    with self.assertRaises(ValueError):
                        prefs.update({"gumball_rotate_view_around": "yes"})
                finally:
                    prefs.reset_cache()

    def test_ui_wiring_present_for_menu_checked_state_and_orbit_dispatch(self):
        ui_src = (ROOT / "narwhal3d" / "ui.py").read_text(encoding="utf-8")
        self.assertIn('if action == "toggle_rotate_view_around":', ui_src)
        self.assertIn("gumball_rotate_view_around()", ui_src)
        self.assertIn("set_gumball_rotate_view_around(not gumball_rotate_view_around())", ui_src)
        self.assertIn("_resolve_rotate_pivot(sp.region_3d)", ui_src)
        self.assertIn("native_orbit_pivot.orbit_around_pivot(", ui_src)


if __name__ == "__main__":
    unittest.main()
