"""Live DLL adapter, parity, menu-truthfulness, and fail-closed tests for gumball policy (#381)."""
from __future__ import annotations

import ast
import ctypes as C
import json
import os
from pathlib import Path
import subprocess
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import gumball  # noqa: E402

TRACE_PATH = ROOT / "native/ui_core/tests/data/gumball_policy_trace.json"


class GumballPolicyAdapterTests(unittest.TestCase):
    def test_frozen_trace_parity_through_dll(self):
        trace = json.loads(TRACE_PATH.read_text(encoding="utf-8"))

        for case in trace["mode_cases"]:
            m = case["mode"]
            self.assertEqual(gumball.mode_is_implemented(m), case["implemented"], m)
            self.assertEqual(
                gumball.mode_not_implemented_message(m),
                case["not_implemented_messages"]["none"],
            )
            self.assertEqual(
                gumball.mode_not_implemented_message(m, "rotate"),
                case["not_implemented_messages"]["rotate"],
            )
            self.assertEqual(gumball.snappy_applies(m), case["snappy_applies"])

        for case in trace["numeric_cases"]:
            m = case["mode"]
            self.assertEqual(gumball.numeric_kind(m), case["kind"])
            for ax_key, ax in (("None", None), ("0", 0), ("1", 1), ("2", 2)):
                self.assertEqual(gumball.numeric_prompt(m, ax), case["prompts"][ax_key])
            self.assertEqual(
                gumball.numeric_not_available_message(m),
                case["not_available_message"],
            )

        for case in trace["alignment_cases"]:
            inp = case["input"]
            self.assertEqual(gumball.canonical_alignment(inp), case["canonical"])
            self.assertEqual(gumball.alignment_is_implemented(inp), case["implemented"])
            self.assertEqual(
                gumball.alignment_not_implemented_message(inp),
                case["not_implemented_none"],
            )
            self.assertEqual(
                gumball.alignment_not_implemented_message(inp, reason="Mesh"),
                case["not_implemented_mesh"],
            )

        for case in trace["copy_cases"]:
            k = case["kind"]
            self.assertEqual(gumball.copy_is_available(k), case["available"])
            self.assertEqual(
                gumball.copy_not_available_message(k),
                case["not_available_message"],
            )
        self.assertEqual(gumball.toggle_copy(False), trace["toggle_copy"]["from_false"])
        self.assertEqual(gumball.toggle_copy(True), trace["toggle_copy"]["from_true"])
        for case in trace["alt_release_cases"]:
            self.assertEqual(
                gumball.alt_release_ends_copy(case["held_ms"], case["hold_ms"]),
                case["ends_copy"],
            )

        for case in trace["relocate_cases"]["relocated_origin"]:
            self.assertEqual(
                list(gumball.relocated_origin(case["default"], case["offset"])),
                case["result"],
            )
        for case in trace["relocate_cases"]["relocate_offset"]:
            self.assertEqual(
                list(gumball.relocate_offset(case["current"], case["delta"])),
                case["result"],
            )
        for case in trace["relocate_cases"]["is_relocated"]:
            self.assertEqual(gumball.is_relocated(case["offset"]), case["result"])
        for case in trace["relocate_cases"]["relocate_drag_delta"]:
            got = gumball.relocate_drag_delta(
                case["kind"], case["axis_dir"], case["start"], case["cursor"]
            )
            self.assertEqual(list(got) if got is not None else None, case["result"])

        self.assertEqual([list(e) for e in gumball.MENU_ENTRIES], trace["menu_entries"])
        self.assertEqual(list(gumball.MENU_KEYS), trace["menu_keys"])
        for case in trace["menu_lookup_cases"]:
            k = case["key"]
            got = gumball.menu_entry(k)
            self.assertEqual(list(got) if got is not None else None, case["entry"])
            self.assertEqual(gumball.menu_is_implemented(k), case["implemented"])
            self.assertEqual(
                gumball.menu_not_implemented_message(k),
                case["not_implemented_message"],
            )
        for sc in trace["menu_row_states"]:
            st = sc["state"]
            rows = gumball.menu_rows(
                st["enabled"],
                st["snappy"],
                st["alignment"],
                st["drag_strength"],
                gumball.is_relocated(st["offset"]),
                st["autoreset"],
                st["rotate_view_around"],
            )
            self.assertEqual(
                [
                    {"key": r["key"], "text": r["text"], "separator_after": r["separator_after"]}
                    for r in rows
                ],
                sc["rows"],
            )

        for case in trace["tooltip_cases"]:
            self.assertEqual(list(gumball.tooltip(case["kind"])), case["lines"])
        for case in trace["drag_label_cases"]:
            self.assertEqual(
                gumball.drag_label(case["kind"], case["axis"], case["amount"]),
                case["label"],
            )

        last_t, last_k = 0.0, None
        for ev in trace["double_click_trace"]:
            step = gumball.double_click_step(last_t, last_k, ev["key"], ev["now"], 0.5)
            self.assertEqual(step["is_double_click"], ev["is_double_click"])
            self.assertEqual(step["new_last_time"], ev["new_last_time"])
            self.assertEqual(step["new_last_key"], ev["new_last_key"])
            last_t, last_k = step["new_last_time"], step["new_last_key"]

    def test_every_menu_entry_and_mode_truthfulness(self):
        for label, key, implemented in gumball.MENU_ENTRIES:
            plan = gumball.menu_action(key, is_relocated_flag=False)
            self.assertEqual(plan["implemented"], implemented, key)
            if implemented:
                self.assertNotEqual(plan["action"], "none", key)
            else:
                self.assertEqual(plan["action"], "none", key)
                self.assertIn("not implemented yet", plan["message"])
                self.assertIn(label, plan["message"])

        # Independent truthfulness check for unimplemented drag modes (mutated in #381).
        for unimpl in (gumball.EXTRUDE, gumball.EXTRUDE_BOTH, gumball.CUT):
            self.assertFalse(gumball.mode_is_implemented(unimpl), unimpl)
            self.assertNotIn(unimpl, gumball.IMPLEMENTED_MODES)
            self.assertIn("not implemented yet", gumball.mode_not_implemented_message(unimpl))

    def test_ui_policy_wrappers_route_through_gumball_dll(self):
        # Verify ui.py functions use gumball's Rust-backed policy wrappers without Python tables.
        src = (ROOT / "narwhal3d/ui.py").read_text(encoding="utf-8")
        tree = ast.parse(src)
        funcs = {n.name: ast.get_source_segment(src, n) for n in tree.body if isinstance(n, ast.FunctionDef)}
        self.assertIn("gumball.double_click_step(", funcs["_gumball_is_double_click"])
        self.assertIn("gumball.menu_rows(", funcs["_draw_gumball_menu_into"])
        self.assertIn("gumball.menu_action(", funcs["_gumball_menu_action"])
        self.assertIn("gumball.relocate_begin_prompt(", funcs["_gumball_relocate_begin"])
        self.assertIn("gumball.relocate_commit_message(", funcs["_gumball_relocate_commit"])

        # Execute _gumball_is_double_click and _draw_gumball_menu_into ASTs against live DLL.
        dc_scope = {"_last_gumball_click": (0.0, None), "DOUBLE_CLICK_SECONDS": 0.5, "gumball": gumball}
        exec(compile(funcs["_gumball_is_double_click"], "ui.py", "exec"), dc_scope)  # noqa: S102
        fn_dc = dc_scope["_gumball_is_double_click"]
        self.assertFalse(fn_dc(("move", 0), now=1.0))
        self.assertTrue(fn_dc(("move", 0), now=1.2))
        self.assertFalse(fn_dc(("move", 0), now=1.3))

        class _Op:
            def __init__(self, text):
                self.text, self.entry = text, ""

        drawn = []

        class _Layout:
            def operator(self, _op_id, text=""):
                op = _Op(text)
                drawn.append(("op", op))
                return op

            def separator(self):
                drawn.append(("sep", None))

        menu_scope = {
            "gumball": gumball,
            "gumball_enabled": lambda: True,
            "gumball_snappy": lambda: True,
            "gumball_alignment": lambda: "CPlane",
            "gumball_drag_strength": lambda: 100.0,
            "gumball_offset": lambda: (0.0, 0.0, 0.0),
            "gumball_autoreset": lambda: False,
            "gumball_rotate_view_around": lambda: False,
        }
        exec(compile(funcs["_draw_gumball_menu_into"], "ui.py", "exec"), menu_scope)  # noqa: S102
        menu_scope["_draw_gumball_menu_into"](_Layout())
        self.assertEqual(len([d for d in drawn if d[0] == "op"]), 15)

    def test_missing_or_mismatched_library_fails_closed(self):
        env = dict(os.environ)
        env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core.bin")
        proc = subprocess.run(
            [
                sys.executable, "-I", "-c",
                f"import sys; sys.path.insert(0, {str(ROOT)!r}); "
                "from narwhal3d import gumball; gumball.menu_is_implemented('reset')",
            ],
            env=env, capture_output=True, text=True, check=False,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("GumballNativeError", proc.stderr)

        lib = gumball._library()
        self.assertEqual(lib.narwhal_ui_gumball_policy_abi(), 1)
        req = C.c_size_t(0)
        self.assertEqual(lib.narwhal_ui_gumball_policy_eval(0, None, 0, None, 0, C.byref(req)), 3)
        self.assertGreater(req.value, 100)


if __name__ == "__main__":
    unittest.main()
