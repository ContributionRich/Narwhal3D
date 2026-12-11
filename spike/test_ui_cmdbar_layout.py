"""Parity, snapshot, boundary, and benchmark tests for native command-bar layout (#212).

Exercises the real compiled `narwhal_ui_core` library through `narwhal3d/native_cmdbar.py`
without importing `bpy`.
"""
import importlib.util
import math
from pathlib import Path
import sys
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]


def _load(name, rel_path):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel_path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cmdbar = _load("_cmdbar_ref_test", "narwhal3d/cmdbar.py")
native_cmdbar = _load("_native_cmdbar_test", "narwhal3d/native_cmdbar.py")


def measure_7px(text):
    return 7.0 * len(text)


class CmdbarLayoutParityTests(unittest.TestCase):
    def setUp(self):
        self.layout = native_cmdbar.CmdbarLayout()

    def tearDown(self):
        self.layout.close()

    def test_no_bpy_imported(self):
        self.assertNotIn("bpy", sys.modules)

    def test_parity_with_pure_command_bar_layout_and_history(self):
        for height in (12, 24, 40, 60, 94, 160):
            for n_hist in (0, 1, 3, 10, 25):
                prompt_y, hist_ys, max_hist = cmdbar.command_bar_layout(
                    height, n_hist, cmdbar.LINE_H, cmdbar.PAD_Y
                )
                snap = self.layout.publish(
                    width=800.0,
                    height=float(height),
                    line_h=float(cmdbar.LINE_H),
                    pad_x=float(cmdbar.PAD_X),
                    pad_y=float(cmdbar.PAD_Y),
                    history_count=n_hist,
                    scroll_offset=0,
                )
                self.assertEqual(snap.prompt_y, float(prompt_y))
                self.assertEqual(snap.max_history, max_hist)
                self.assertEqual(snap.visible_history, len(hist_ys))
                items = snap.read_items()
                native_hist_ys = [
                    it["rect"][1]
                    for it in items
                    if it["kind"] == native_cmdbar.ITEM_HISTORY_ROW
                ]
                self.assertEqual(native_hist_ys, [float(y) for y in hist_ys])

    def test_parity_with_option_boxes_and_hit_option(self):
        segments = [
            ("Radius ( ", None),
            ("Deformable=No", "Deformable"),
            ("  ", None),
            ("2Point", "2Point"),
            ("  ", None),
            ("3Point", "3Point"),
            (" ):", None),
        ]
        ref_boxes = cmdbar.option_boxes(segments, measure_7px, x0=cmdbar.PAD_X)
        snap = self.layout.publish(
            width=1000.0,
            height=94.0,
            line_h=float(cmdbar.LINE_H),
            pad_x=float(cmdbar.PAD_X),
            pad_y=float(cmdbar.PAD_Y),
            segments=segments,
            measure=measure_7px,
            active_modes=("2Point",),
            hovered_option="3Point",
        )
        items = snap.read_items()
        opt_items = [
            it for it in items if it["kind"] == native_cmdbar.ITEM_OPTION_SEGMENT
        ]
        self.assertEqual(len(opt_items), len(ref_boxes))
        for it, (name, x0, x1) in zip(opt_items, ref_boxes):
            self.assertEqual(snap.option_names[it["index"]], name)
            self.assertEqual(it["rect"][0], x0)
            self.assertEqual(it["rect"][2], x1)
            mid_x = (x0 + x1) * 0.5
            mid_y = (it["rect"][1] + it["rect"][3]) * 0.5
            hit = snap.hit(mid_x, mid_y)
            self.assertEqual(hit["kind"], native_cmdbar.HIT_OPTION)
            self.assertEqual(hit["name"], cmdbar.hit_option(mid_x, ref_boxes))
            self.assertEqual(hit["rect"], it["rect"])
            # Half-open right edge must not hit this option
            right_hit = snap.hit(x1, mid_y)
            self.assertNotEqual(right_hit["name"], name)

    def test_parity_with_completion_rows_and_divider(self):
        matches = ["Circle", "Cone", None, "Arc"]
        ref_rows = cmdbar.completion_rows(
            matches,
            prompt_y=cmdbar.PAD_Y,
            line_h=cmdbar.LINE_H,
            height=94,
            pad_y=cmdbar.PAD_Y,
        )
        snap = self.layout.publish(
            width=600.0,
            height=94.0,
            line_h=float(cmdbar.LINE_H),
            pad_x=float(cmdbar.PAD_X),
            pad_y=float(cmdbar.PAD_Y),
            completions=matches,
            max_completions=cmdbar.MAX_COMPLETIONS,
            highlighted_completion=0,
        )
        items = snap.read_items()
        comp_items = [
            it for it in items if it["kind"] == native_cmdbar.ITEM_COMPLETION_ROW
        ]
        self.assertEqual(len(comp_items), len(ref_rows))
        for it, (name, row_y) in zip(comp_items, ref_rows):
            self.assertEqual(it["rect"][1], float(row_y))
            mid_y = row_y + cmdbar.LINE_H * 0.5
            hit = snap.hit(50.0, mid_y)
            if name is None:
                # Blank-line divider is not clickable
                self.assertEqual(hit["kind"], native_cmdbar.HIT_BACKGROUND)
                self.assertIsNone(hit["name"])
            else:
                self.assertEqual(hit["kind"], native_cmdbar.HIT_COMPLETION)
                self.assertEqual(
                    hit["name"], cmdbar.hit_completion(mid_y, ref_rows, cmdbar.LINE_H)
                )
                self.assertEqual(hit["rect"], it["rect"])

    def test_resize_dpi_clipping_scroll_and_stale_snapshot_rejection(self):
        segments = [
            ("Cmd ", None),
            ("Alpha", "Alpha"),
            (" ", None),
            ("BetaLongOption", "BetaLongOption"),
            (" ", None),
            ("Gamma", "Gamma"),
        ]
        # Narrow width=140, pad_x=8 -> clip_x = [8, 132]
        # Cmd=28 [8,36), Alpha=35 [36,71), sp=7 [71,78), BetaLongOption=98 [78,176)->clipped [78,132), Gamma clipped out
        s1 = self.layout.publish(
            width=140.0,
            height=94.0,
            scale=1.0,
            scale_metrics=True,
            history_count=12,
            scroll_offset=2,
            segments=segments,
            measure=measure_7px,
        )
        self.assertEqual(s1.revision, 1)
        self.assertEqual(s1.scroll_offset, 2)
        items1 = s1.read_items()
        opts1 = [
            it for it in items1 if it["kind"] == native_cmdbar.ITEM_OPTION_SEGMENT
        ]
        self.assertEqual(len(opts1), 2)
        self.assertEqual(opts1[1]["rect"][2], 132.0)
        self.assertTrue(opts1[1]["flags"] & native_cmdbar.ITEM_FLAG_CLIPPED)
        # Inside clipped BetaLongOption -> hits BetaLongOption; at clip edge 132.0 -> background
        self.assertEqual(s1.hit(131.5, 10.0)["name"], "BetaLongOption")
        self.assertEqual(s1.hit(132.0, 10.0)["kind"], native_cmdbar.HIT_BACKGROUND)

        # DPI change to 2.0 + resize -> revision 2; s1 must now be rejected as stale!
        s2 = self.layout.publish(
            width=400.0,
            height=200.0,
            scale=2.0,
            scale_metrics=True,
            history_count=12,
            scroll_offset=999,
            segments=segments,
            measure=measure_7px,
        )
        self.assertEqual(s2.revision, 2)
        self.assertEqual(s2.effective_scale, 2.0)
        self.assertEqual(s2.effective_line_h, 32.0)
        self.assertEqual(s2.scroll_offset, s2.max_scroll)

        with self.assertRaises(native_cmdbar.StaleSnapshotError):
            s1.read_items()
        with self.assertRaises(native_cmdbar.StaleSnapshotError):
            s1.hit(50.0, 10.0)

        # Non-finite pointer rejected cleanly
        with self.assertRaises(ValueError):
            s2.hit(math.nan, 10.0)

        # Missing explicit measure callback for segments raises ValueError
        with self.assertRaises(ValueError):
            self.layout.publish(width=400.0, height=94.0, segments=segments, measure=None)

        # Negative unsigned counts rejected cleanly before FFI wraparound
        for kwargs in (
            {"history_count": -1},
            {"scroll_offset": -1},
            {"max_completions": -1},
        ):
            with self.assertRaises(ValueError):
                self.layout.publish(width=400.0, height=94.0, **kwargs)

    def test_redraw_layout_micro_benchmark(self):
        segments = [
            ("Radius ( ", None),
            ("Deformable=No", "Deformable"),
            ("  ", None),
            ("2Point", "2Point"),
            ("  ", None),
            ("3Point", "3Point"),
            (" ):", None),
        ]
        iterations = 1000
        t0 = time.perf_counter()
        for i in range(iterations):
            snap = self.layout.publish(
                width=800.0 + (i % 50),
                height=94.0,
                scale=1.0,
                history_count=20,
                scroll_offset=i % 5,
                segments=segments,
                measure=measure_7px,
            )
            items = snap.read_items()
            hit = snap.hit(80.0, 10.0)
            self.assertGreater(len(items), 3)
            self.assertNotEqual(hit["kind"], native_cmdbar.HIT_OUTSIDE)
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        print(
            f"[bench] {iterations} cmdbar publish+read+hit cycles: "
            f"{elapsed_ms:.2f} ms ({elapsed_ms / iterations:.4f} ms/frame)"
        )
        self.assertLess(elapsed_ms, 10_000.0)

    def test_console_layout_items_and_option_clicks_at_scale_1_and_2(self):
        segments = [
            ("Radius ( ", None),
            ("Deformable=No", "Deformable"),
            ("  ", None),
            ("2Point", "2Point"),
            ("  ", None),
            ("3Point", "3Point"),
            (" ):", None),
        ]
        for scale in (1.0, 2.0):
            measure = lambda text, s=scale: 7.0 * s * len(text)
            snap = self.layout.publish_console(
                width=800.0 * scale,
                height=(78.0 + 65.0) * scale,
                scale=scale,
                tab_row_h=78.0 * scale,
                console_margin=5.0 * scale,
                input_font=14.0 * scale,
                option_band_h=16.0 * scale,
                history_count=4,
                segments=segments,
                measure=measure,
                active_modes=("2Point",),
                hovered_option="3Point",
                trailing_space=measure(" "),
                input_active=True,
                selection_range=(14.0 * scale, 42.0 * scale),
                caret_x=28.0 * scale,
            )
            items = snap.read_items()
            cbox = next(it for it in items if it["kind"] == native_cmdbar.ITEM_CONSOLE_BOX)
            bx0, by0, bx1, by1 = cbox["rect"]

            # Focus line, history row, input text, selection, and caret are all emitted.
            for kind in (
                native_cmdbar.ITEM_FOCUS_LINE,
                native_cmdbar.ITEM_HISTORY_ROW,
                native_cmdbar.ITEM_INPUT_TEXT,
                native_cmdbar.ITEM_SELECTION_RECT,
                native_cmdbar.ITEM_CARET_RECT,
            ):
                found = [it for it in items if it["kind"] == kind]
                self.assertEqual(len(found), 1, (scale, kind))

            # Every option hit rect lies inside the console box and clicks resolve at center & below baseline.
            opt_items = [it for it in items if it["kind"] == native_cmdbar.ITEM_OPTION_SEGMENT]
            self.assertEqual(len(opt_items), 3)
            for it, expected_name in zip(opt_items, ("Deformable", "2Point", "3Point")):
                x0, y0, x1, y1 = it["rect"]
                self.assertGreaterEqual(x0, bx0)
                self.assertGreaterEqual(y0, by0)
                self.assertLessEqual(x1, bx1)
                self.assertLessEqual(y1, by1)
                cx = (x0 + x1) * 0.5
                # Center click selects the option.
                hit_mid = snap.hit(cx, (y0 + y1) * 0.5)
                self.assertEqual(hit_mid["kind"], native_cmdbar.HIT_OPTION)
                self.assertEqual(hit_mid["name"], expected_name)
                # Below-baseline click (within hit slack) selects the option.
                hit_below = snap.hit(cx, snap.prompt_y - 1.0 * scale)
                self.assertEqual(hit_below["kind"], native_cmdbar.HIT_OPTION)
                self.assertEqual(hit_below["name"], expected_name)

            # Active-mode underline sits directly under "2Point".
            underlines = [it for it in items if it["kind"] == native_cmdbar.ITEM_MODE_UNDERLINE]
            self.assertEqual(len(underlines), 1)
            u = underlines[0]
            self.assertEqual(snap.option_names[u["index"]], "2Point")
            self.assertEqual(u["rect"][0], opt_items[1]["rect"][0])
            self.assertEqual(u["rect"][2], opt_items[1]["rect"][2])
            self.assertLess(u["rect"][3], snap.prompt_y)

    def test_console_layout_omits_box_below_minimum_height(self):
        snap = self.layout.publish_console(
            width=600.0,
            height=78.0 + 10.0 + 8.0,  # console_h == 8.0 == minimum -> omitted
            scale=1.0,
            tab_row_h=78.0,
            console_margin=5.0,
            input_font=14.0,
            option_band_h=16.0,
        )
        items = snap.read_items()
        self.assertFalse(any(it["kind"] == native_cmdbar.ITEM_CONSOLE_BOX for it in items))


if __name__ == "__main__":
    unittest.main()
