"""Focused DLL adapter, parity, round-trip, and fail-closed tests for keymap_policy (#366)."""
from __future__ import annotations

import ctypes as C
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_keymap_policy as kp  # noqa: E402

TRACE_PATH = ROOT / "native/ui_core/tests/data/keymap_policy_trace.json"


class _FakeKMI:
    def __init__(self, idname, map_type, key_type, value="PRESS",
                 ctrl=False, shift=False, alt=False, oskey=False, any_mod=False, active=True):
        self.idname = idname
        self.map_type = map_type
        self.type = key_type
        self.value = value
        self.ctrl = ctrl
        self.shift = shift
        self.alt = alt
        self.oskey = oskey
        self.any = any_mod
        self.active = active


class KeymapPolicyAdapterTest(unittest.TestCase):
    def test_tables_shape_and_independent_entries(self):
        tbl = kp.tables()
        self.assertEqual(len(tbl["shortcuts"]), 25)
        self.assertEqual(len(tbl["typeable"]), 26)
        self.assertEqual(tbl["typeable"][0], "a")
        self.assertEqual(tbl["typeable"][-1], "z")
        self.assertEqual(tbl["typeable_upper"], [c.upper() for c in tbl["typeable"]])
        self.assertEqual(len(tbl["nav_modifiers"]), 8)
        self.assertEqual(tbl["ctrl_wheel_zoom_keys"], (("WHEELINMOUSE", 1), ("WHEELOUTMOUSE", -1)))
        self.assertEqual(
            tbl["suppress_target_keymaps"],
            ("Object Mode", "3D View", "Object Non-modal"),
        )
        # Independently verify key application shortcuts
        self.assertIn(("3D View", "VIEW_3D", "DEL", {}, "narwhal.run_command", "Delete"), tbl["shortcuts"])
        self.assertIn(("Window", "EMPTY", "S", {"ctrl": True}, "narwhal.run_command", "Save"), tbl["shortcuts"])
        self.assertIn(("Window", "EMPTY", "Z", {"ctrl": True, "shift": True}, "narwhal.run_command", "Redo"), tbl["shortcuts"])

    def test_frozen_trace_parity_through_dll(self):
        trace = json.loads(TRACE_PATH.read_text(encoding="utf-8"))
        cases = trace["cases"]
        descriptors = [
            (
                c["keymap_name"],
                c["idname"],
                c["map_type"],
                c["key_type"],
                c["value"],
                c["ctrl"],
                c["shift"],
                c["alt"],
                c["oskey"],
                c["any"],
            )
            for c in cases
        ]
        got = kp.evaluate_suppression(descriptors)
        expected = [(c["index"], c["reason"]) for c in cases if c["suppress"]]
        self.assertEqual(got, expected)

    def test_new_competing_binding_and_suppress_restore_round_trip(self):
        # Simulated factory keyconfig with active, pre-inactive, safe, and newly injected competitors.
        keymaps = {
            "Object Mode": [
                _FakeKMI("transform.translate", "KEYBOARD", "G", active=True),
                _FakeKMI("object.delete", "KEYBOARD", "DEL", active=True),
                _FakeKMI("object.join", "KEYBOARD", "J", ctrl=True, active=True),
                _FakeKMI("object.select_all", "KEYBOARD", "A", ctrl=True, active=True),
                # Already inactive before suppression: must remain inactive after restore.
                _FakeKMI("transform.rotate", "KEYBOARD", "R", active=False),
                # Newly injected competing binding must be caught.
                _FakeKMI("object.newly_added_mutator", "KEYBOARD", "K", ctrl=True, active=True),
            ],
            "3D View": [
                _FakeKMI("view3d.copybuffer", "KEYBOARD", "C", ctrl=True, active=True),
                _FakeKMI("view3d.select_lasso", "MOUSE", "RIGHTMOUSE", "CLICK_DRAG", ctrl=True, active=True),
                _FakeKMI("narwhal.begin_typing", "KEYBOARD", "G", active=True),
                _FakeKMI("narwhal.navigate", "MOUSE", "RIGHTMOUSE", active=True),
            ],
        }
        initial_active = {
            (km_name, idx): kmi.active
            for km_name, items in keymaps.items()
            for idx, kmi in enumerate(items)
        }

        # Suppress active competitors using the exact ui.py host glue protocol.
        suppressed = []
        candidates = []
        descriptors = []
        for name, items in keymaps.items():
            for kmi in items:
                if not kmi.active:
                    continue
                candidates.append((name, kmi))
                descriptors.append((
                    name, kmi.idname, kmi.map_type, kmi.type, kmi.value,
                    kmi.ctrl, kmi.shift, kmi.alt, kmi.oskey, kmi.any,
                ))
        matches = kp.evaluate_suppression(descriptors)
        for idx, _reason in matches:
            name, kmi = candidates[idx]
            kmi.active = False
            desc = (name, kmi.type, kmi.idname)
            if desc not in suppressed:
                suppressed.append(desc)

        # Verify expected items were suppressed and safe/narwhal items stayed active.
        self.assertFalse(keymaps["Object Mode"][0].active)  # G translate
        self.assertFalse(keymaps["Object Mode"][1].active)  # DEL delete
        self.assertFalse(keymaps["Object Mode"][2].active)  # Ctrl+J join
        self.assertTrue(keymaps["Object Mode"][3].active)   # Ctrl+A select_all (safe)
        self.assertFalse(keymaps["Object Mode"][4].active)  # pre-inactive R
        self.assertFalse(keymaps["Object Mode"][5].active)  # newly injected mutator
        self.assertFalse(keymaps["3D View"][0].active)      # Ctrl+C copybuffer
        self.assertFalse(keymaps["3D View"][1].active)      # Ctrl+RMB lasso
        self.assertTrue(keymaps["3D View"][2].active)       # narwhal.begin_typing
        self.assertTrue(keymaps["3D View"][3].active)       # narwhal.navigate

        # Restore using the exact ui.py descriptor restore protocol.
        for name, items in keymaps.items():
            for kmi in items:
                if not kmi.active and (name, kmi.type, kmi.idname) in suppressed:
                    kmi.active = True
        suppressed.clear()

        after_active = {
            (km_name, idx): kmi.active
            for km_name, items in keymaps.items()
            for idx, kmi in enumerate(items)
        }
        self.assertEqual(after_active, initial_active)

    def test_empty_and_direct_c_abi_short_buffer(self):
        self.assertEqual(kp.evaluate_suppression([]), [])
        lib = kp.library()
        self.assertEqual(lib.narwhal_ui_keymap_policy_abi(), 1)
        out_len = C.c_size_t(0)
        status = lib.narwhal_ui_keymap_policy_tables_v1(None, 0, C.byref(out_len))
        self.assertEqual(status, kp.STATUS_SHORT)
        self.assertGreater(out_len.value, 100)

    def test_missing_library_fails_closed(self):
        env = dict(os.environ)
        env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core_lib.bin")
        proc = subprocess.run(
            [
                sys.executable,
                "-I",
                "-c",
                (
                    f"import sys; sys.path.insert(0, {str(ROOT)!r}); "
                    "from narwhal3d import native_keymap_policy as kp; "
                    "kp.tables()"
                ),
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("RuntimeError", proc.stderr)


if __name__ == "__main__":
    unittest.main()
