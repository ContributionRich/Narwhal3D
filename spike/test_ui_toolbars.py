#!/usr/bin/env python3
"""Focused Python/FFI boundary tests for Rust-backed toolbar tab-row & scroll layout (#371)."""
from __future__ import annotations

import math
import os
from pathlib import Path
import subprocess
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_toolbars, toolbars  # noqa: E402


class TestToolbarNativeBoundary(unittest.TestCase):
    def test_metadata_icons_and_coverage(self):
        self.assertEqual(toolbars.container_name(), "Narwhal 3D")
        names = toolbars.tab_names()
        self.assertEqual(len(names), 15)
        self.assertEqual(toolbars.default_tab(), "Standard")
        for name in names:
            self.assertIsNotNone(toolbars.category_icon(name))
        self.assertIsNone(toolbars.category_icon("No Such Category"))
        enabled, total = toolbars.coverage({"move", "hide", "booleanunion"})
        self.assertEqual(total, 525)
        self.assertGreaterEqual(enabled, 3)

    def test_tab_row_and_category_boxes_and_hit(self):
        names = toolbars.tab_names()
        widths = [len(n) * 7.0 for n in names]
        wide = toolbars.tab_row_boxes(names, widths, 10000.0)
        self.assertEqual([b[0] for b in wide], list(names))
        self.assertEqual(wide[0], ("Standard", 0.0, 76.0))
        limited = toolbars.tab_row_boxes(names, widths, wide[1][2])
        self.assertEqual(len(limited), 2)
        self.assertEqual(toolbars.tabs_hidden(names, limited), 13)
        self.assertEqual(toolbars.hit_tab_row(10.0, 95.0, wide, 100.0), "Standard")
        self.assertEqual(toolbars.hit_tab_row(10.0, 100.0, wide, 100.0), "Standard")
        self.assertEqual(toolbars.hit_tab_row(10.0, 82.0, wide, 100.0), "Standard")
        self.assertIsNone(toolbars.hit_tab_row(10.0, 100.1, wide, 100.0))
        self.assertIsNone(toolbars.hit_tab_row(10.0, 100.5, wide, 100.0))
        self.assertIsNone(toolbars.hit_tab_row(10.0, 81.9, wide, 100.0))
        right_edge = wide[-1][2]
        self.assertEqual(toolbars.hit_tab_row(right_edge - 0.1, 95.0, wide, 100.0), wide[-1][0])
        self.assertIsNone(toolbars.hit_tab_row(right_edge, 95.0, wide, 100.0))
        self.assertIsNone(toolbars.hit_tab_row(right_edge + 0.5, 95.0, wide, 100.0))
        self.assertEqual(toolbars.hit_tab_row(10.0, 100.0, wide, 100.0, row_h=0.0), "Standard")
        self.assertIsNone(toolbars.hit_tab_row(10.0, 99.9, wide, 100.0, row_h=0.0))
        self.assertIsNone(toolbars.hit_tab_row(10.0, 100.0, wide, 100.0, row_h=-1.0))

        narrow = toolbars.category_boxes(names, 500, 80, gap=2, x0=5)
        self.assertEqual(len(narrow), 6)
        self.assertEqual(narrow[0], ("Standard", 5.0, 85.0))
        self.assertEqual(toolbars.tabs_hidden(names, narrow), 9)

    def test_context_grid_and_bounded_scroll(self):
        self.assertEqual(toolbars.context_grid(37, 120, 600, 35), (35.0, 37))
        self.assertEqual(toolbars.context_grid(50, 120, 400, 35), (26.0, 45))
        cell, shown = toolbars.context_grid(50, 120, 500, 35)
        self.assertEqual(shown, 50)
        self.assertAlmostEqual(cell, 500.0 / 17.0, places=9)

        self.assertEqual(toolbars.bounded_scroll_offset(-10, 260, 200), (0.0, 60.0))
        self.assertEqual(toolbars.bounded_scroll_offset(90, 260, 200), (60.0, 60.0))
        self.assertEqual(toolbars.bounded_scroll_offset(10, 0, 200), (0.0, 0.0))

    def test_category_and_context_scroll_layouts_and_indicator(self):
        cat = toolbars.category_scroll_layout(["A", "A", "C"], (10, 20, 210, 80), 90)
        self.assertEqual(
            (cat["offset"], cat["max_offset"], cat["content_extent"], cat["total"]),
            (60.0, 60.0, 260.0, 3),
        )
        self.assertEqual(cat["cells"][0], (0, -43.0, 27.0, 37.0, 73.0))
        self.assertEqual(cat["hit_cells"][0], (0, 10.0, 27.0, 37.0, 73.0))
        self.assertIsNone(toolbars.hit_scroll(5, 40, cat))
        self.assertEqual(toolbars.hit_scroll(70, 40, cat), 1)
        self.assertEqual(toolbars.category_scroll_layout(["A", "B"], (0, 0, 177, 60))["max_offset"], 0.0)

        grid = toolbars.context_scroll_layout(50, (10, 20, 129, 120), 9999)
        self.assertEqual(
            (grid["offset"], grid["max_offset"], grid["content_extent"], grid["content_width"],
             grid["max_x_offset"], grid["total"]),
            (551.0, 551.0, 651.0, 119.0, 0.0, 50),
        )
        self.assertEqual(grid["cells"][0], (42, 14.0, 100.0, 49.0, 135.0))
        self.assertEqual(grid["hit_cells"][0], (42, 14.0, 100.0, 49.0, 120.0))
        self.assertEqual(toolbars.context_scroll_layout(6, (0, 0, 119, 81))["max_offset"], 0.0)
        self.assertEqual(toolbars.context_scroll_layout(6, (0, 0, 119, 80))["max_offset"], 1.0)

        empty = toolbars.context_scroll_layout(0, (0, 0, 119, 100), 999)
        self.assertEqual((empty["total"], empty["offset"], empty["max_offset"], empty["cells"]), (0, 0.0, 0.0, ()))

        linked = [types.SimpleNamespace(link="Circle")]
        partial = toolbars.context_scroll_layout(1, (0, 0, 20, 40))
        self.assertEqual(toolbars.context_scroll_action_at(19, 6, partial, linked), (0, "command"))
        self.assertIsNone(toolbars.context_scroll_action_at(37, 6, partial, linked))
        scrolled = toolbars.context_scroll_layout(1, (0, 0, 20, 40), x_offset=20)
        self.assertEqual(toolbars.context_scroll_action_at(18, 6, scrolled, linked), (0, "flyout"))

        long_grid = toolbars.context_scroll_layout(50, (0, 0, 126, 200))
        bar = toolbars.scroll_indicator(long_grid)
        self.assertIsNotNone(bar)
        self.assertEqual(bar["thumb"][3], bar["track"][3])
        self.assertIsNone(toolbars.scroll_indicator(toolbars.context_scroll_layout(3, (0, 0, 126, 200))))

    def test_snapshot_draw_and_hit_reuse(self):
        snap = native_toolbars.ToolbarSnapshot()
        try:
            names = toolbars.tab_names()
            draw, hits = snap.publish_category_scroll(names, (0, 20, 200, 80), 0.0, button_w=80.0, gap=3.0, pad=7.0)
            self.assertGreater(len(draw), 0)
            self.assertEqual(len(draw), len(hits))
            self.assertEqual(snap.hit_tab_name(20.0, 50.0), "Standard")
            self.assertIsNone(snap.hit_tab_name(20.0, 19.0))
            # Republish scrolled; same handle updates revision and hit-testing tracks it
            snap.publish_category_scroll(names, (0, 20, 200, 80), 90.0, button_w=80.0, gap=3.0, pad=7.0)
            self.assertEqual(snap.hit_tab_name(20.0, 50.0), "CPlanes")
        finally:
            snap.close()

    def test_button_presentation_and_activation_preset(self):
        btn = toolbars.Button(
            "Circle", "Circle: diameter", "circle", "points", "Multiple points",
            None, True, False, link="Circle", preset=("Radius/Diameter=Diameter",),
        )
        self.assertEqual(btn.hover_text(), "Circle: diameter\nright-click: Multiple points - not implemented yet")
        self.assertEqual(toolbars.activation_lines(btn), ("circle", "Radius/Diameter=Diameter"))
        self.assertFalse(toolbars.activation_has_rest(btn))
        self.assertIsNotNone(toolbars.button_key(btn))

        # Direct native query 4 & 6 parity with macro.tokenize token shapes
        pause_with_rest = [
            {"kind": "cancel", "raw": "!"},
            {"kind": "command", "name": "Line", "prefixes": ("_",)},
            {"kind": "command", "name": "Vertical", "prefixes": ("_",)},
            {"kind": "pause"},
            {"kind": "command", "name": "BothSides", "prefixes": ("_",)},
        ]
        self.assertEqual(
            native_toolbars.query(4, steps=pause_with_rest, command="line"),
            {"answers": ["Vertical"], "rest": True},
        )
        self.assertEqual(
            native_toolbars.query(6, left="line", right=None, preset=[], steps=pause_with_rest, right_click=False),
            {"lines": ["line", "Vertical"], "has_rest": True},
        )
        pause_no_rest = [{"kind": "command", "name": "Line", "prefixes": ("_",)}, {"kind": "pause"}]
        self.assertEqual(
            native_toolbars.query(4, steps=pause_no_rest, command="line"),
            {"answers": [], "rest": False},
        )
        no_pause = [
            {"kind": "command", "name": "Box", "prefixes": ("_",)},
            {"kind": "option", "name": "_Diagonal", "value": "_Yes"},
            {"kind": "text", "value": "_3Point"},
            {"kind": "enter"},
        ]
        self.assertEqual(
            native_toolbars.query(4, steps=no_pause, command="box"),
            {"answers": ["Diagonal=Yes", "3Point", ""], "rest": False},
        )

    def test_non_finite_floats_and_invalid_metrics_refused(self):
        for bad in (math.nan, math.inf, -math.inf):
            with self.assertRaises(ValueError):
                toolbars.bounded_scroll_offset(bad, 100.0, 50.0)
            with self.assertRaises(ValueError):
                toolbars.category_scroll_layout(["A"], (0, 0, 200, 60), bad)
        with self.assertRaises(ValueError):
            toolbars.category_scroll_layout(["A"], (0, 0, 200, 60), button_w=0)
        with self.assertRaises(ValueError):
            toolbars.context_scroll_layout(3, (0, 0, 119, 100), columns=1.5)

    def test_fail_closed_when_library_missing(self):
        env = dict(os.environ)
        env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_ui_core_lib.dll")
        proc = subprocess.run(
            [sys.executable, "-c", "from narwhal3d import native_toolbars; native_toolbars.library()"],
            cwd=str(ROOT), env=env, capture_output=True, text=True, check=False,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("RuntimeError", proc.stderr)


if __name__ == "__main__":
    unittest.main()
