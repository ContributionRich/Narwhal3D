"""Focused DLL adapter, parity, and fail-closed tests for selection_gesture (#385)."""
from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_selection_gesture as sg  # noqa: E402

TRACE_PATH = ROOT / "native/ui_core/tests/data/selection_gesture_trace.json"


class SelectionGestureAdapterTest(unittest.TestCase):
    def test_gesture_table_and_modifiers(self):
        # Left-to-right is window, right-to-left is crossing, vertical is window.
        self.assertEqual(sg.selection_drag_rect(10, 20, 80, 90, True), ((10.0, 20.0, 80.0, 90.0), "window"))
        self.assertEqual(sg.selection_drag_rect(80, 90, 10, 20, True), ((10.0, 20.0, 80.0, 90.0), "crossing"))
        self.assertEqual(sg.selection_drag_rect(10, 20, 10, 90, True), ((10.0, 20.0, 10.0, 90.0), "window"))
        self.assertIsNone(sg.selection_drag_rect(10, 20, 80, 90, False))

        # Sub-threshold (<= 3.0 px) is a click; > 3.0 px activates drag.
        self.assertFalse(sg.selection_drag_update(10, 20, 13, 23))
        self.assertTrue(sg.selection_drag_update(10, 20, 13.1, 20))

        # Modifiers: plain replace (+ clear subobjects), Shift add, Ctrl remove (wins over Shift).
        self.assertEqual(sg.modifier_action(False, False), ("replace", True))
        self.assertEqual(sg.modifier_action(True, False), ("add", False))
        self.assertEqual(sg.modifier_action(False, True), ("remove", False))
        self.assertEqual(sg.modifier_action(True, True), ("remove", False))

        # End outcomes
        outcome, mode, rect, action = sg.selection_drag_end(
            10, 10, 80, 50, shift=True, was_active=True, has_grips_visible=True
        )
        self.assertEqual(outcome, sg.OUTCOME_DRAG_CONTROL_POINTS)
        self.assertEqual(mode, "window")
        self.assertEqual(rect, (10.0, 10.0, 80.0, 50.0))
        self.assertEqual(action, "add")

        outcome, mode, _, action = sg.selection_drag_end(
            80, 50, 10, 10, ctrl=True, was_active=True
        )
        self.assertEqual(outcome, sg.OUTCOME_DRAG_OBJECTS)
        self.assertEqual(mode, "crossing")
        self.assertEqual(action, "remove")

        outcome, _, _, _ = sg.selection_drag_end(10, 10, 12, 12, was_active=False, has_pick_edge=True)
        self.assertEqual(outcome, sg.OUTCOME_CLICK_EDGE)

    def test_trim_drag_and_click_policies(self):
        active, samples = sg.trim_drag_plan(0, 0, 0, 0, 2.0, 2.0, 6.0, False)
        self.assertFalse(active)
        self.assertEqual(samples, [])

        active, samples = sg.trim_drag_plan(0, 0, 0, 0, 40.0, 0.0, 6.0, False)
        self.assertTrue(active)
        self.assertEqual(len(samples), 7)
        self.assertAlmostEqual(samples[-1][0], 40.0)

        self.assertEqual(sg.trim_drag_step_hit(True, True), (True, False))
        self.assertEqual(sg.trim_drag_step_hit(True, False), (False, False))
        self.assertEqual(sg.trim_drag_step_hit(False, True), (True, True))

        self.assertTrue(sg.trim_drag_command(True, 1))
        self.assertFalse(sg.trim_drag_command(True, 0))
        self.assertFalse(sg.trim_drag_command(False, 1))

        self.assertEqual(sg.trim_drag_excluded(["CurveA"]), frozenset({"CurveA"}))
        self.assertEqual(sg.trim_drag_excluded(["CurveA", "CurveA"]), frozenset({"CurveA"}))
        self.assertEqual(sg.trim_drag_excluded(["CurveA", "CurveB"]), frozenset())
        self.assertEqual(sg.trim_drag_excluded([]), frozenset())

        self.assertTrue(sg.ctrl_shift_group_member_applies(1, 2))
        self.assertFalse(sg.ctrl_shift_group_member_applies(1, 1))
        self.assertFalse(sg.ctrl_shift_group_member_applies(2, 2))

        fb, route, anchor = sg.open_choices_route("edge", 0, False, False, True, False, 100, 50, 20, 30)
        self.assertTrue(fb)
        self.assertEqual(route, sg.ROUTE_NOOP)
        self.assertEqual(anchor, (128.0, 72.0))

        fb, route, _ = sg.open_choices_route("object", 3, False, False, False, False, 0, 0, 0, 0)
        self.assertFalse(fb)
        self.assertEqual(route, sg.ROUTE_OPEN_MENU)

    def test_frozen_trace_parity_through_dll(self):
        trace = json.loads(TRACE_PATH.read_text(encoding="utf-8"))
        for c in trace["drag_cases"]:
            sx, sy = c["start"]
            nx, ny = c["now"]
            self.assertEqual(
                sg.selection_drag_update(sx, sy, nx, ny, c["shift"], c["ctrl"]),
                c["update_active"],
            )
            rect, mode = sg.selection_drag_rect(sx, sy, nx, ny, True)
            self.assertEqual(list(rect), c["rect"])
            self.assertEqual(mode, c["drag_mode"])
            outcome, _, _, action = sg.selection_drag_end(
                sx, sy, nx, ny, shift=c["shift"], ctrl=c["ctrl"], was_active=c["was_active"]
            )
            self.assertEqual(action, c["action"])
            self.assertEqual(outcome == sg.OUTCOME_CLICK_OBJECT, c["end_is_click"])

        for c in trace["trim_cases"]:
            sx, sy = c["start"]
            lx, ly = c["last"]
            nx, ny = c["now"]
            next_active, samples = sg.trim_drag_plan(sx, sy, lx, ly, nx, ny, c["sample_px"], c["active"])
            self.assertEqual(next_active, c["next_active"])
            self.assertEqual(len(samples), len(c["samples"]))
            for got, exp in zip(samples, c["samples"]):
                self.assertAlmostEqual(got[0], exp[0], places=12)
                self.assertAlmostEqual(got[1], exp[1], places=12)

        for c in trace["trim_excluded_cases"]:
            self.assertEqual(sorted(sg.trim_drag_excluded(c["cutters"])), c["excluded"])

        for c in trace["group_cases"]:
            plan = sg.group_candidates(c["group_keys"], c["group_sizes"])
            expected = [(e["target_slot"], e["is_primary"], e["group_size"]) for e in c["expected"]]
            self.assertEqual(plan, expected)

    def test_missing_library_fails_closed(self):
        env = dict(os.environ, NARWHAL_UI_CORE_LIBRARY=str(ROOT / "nonexistent_ui_core.dll"))
        code = (
            "import sys; sys.path.insert(0, r'" + str(ROOT) + "'); "
            "from narwhal3d import native_selection_gesture as sg; sg.modifier_action()"
        )
        proc = subprocess.run([sys.executable, "-B", "-c", code], env=env, capture_output=True, text=True)
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("RuntimeError", proc.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
