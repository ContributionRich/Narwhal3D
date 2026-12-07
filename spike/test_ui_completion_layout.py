"""Parity, snapshot, boundary, and benchmark tests for native completion popup layout (#212).

Exercises the real compiled `narwhal_ui_core` library through
`narwhal3d/native_completion_layout.py` without importing `bpy`.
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


cmdbar = _load("_cmdbar_completion_ref", "narwhal3d/cmdbar.py")
native_completion = _load(
    "_native_completion_layout_test", "narwhal3d/native_completion_layout.py"
)


def measure_7px(text):
    return 7.0 * len(text)


def reference_overlay_rows(matches, x0, y_top, usable_h, line_h=16, max_rows=12):
    """Reference arithmetic mirroring `narwhal3d/ui.py` `_completion_overlay_rows`."""
    if not matches:
        return []
    cap = min(max_rows, max(0, int(usable_h) // line_h))
    names = list(matches)[:max(0, cap)]
    while names and names[-1] is None:
        names.pop()
    return [(name, y_top - (i + 1) * line_h) for i, name in enumerate(names)]


class CompletionPopupLayoutParityTests(unittest.TestCase):
    def setUp(self):
        self.layout = native_completion.CompletionLayout()

    def tearDown(self):
        self.layout.close()

    def test_no_bpy_imported(self):
        self.assertNotIn("bpy", sys.modules)

    def test_parity_with_ui_completion_overlay_and_divider(self):
        names = ["Circle", "Cone", "Copy", "Curve", "Cylinder", "Arc", "Array", "Box"]
        matches = cmdbar.completion_lists("c", names)
        # Matches contain exact prefixes followed by None divider and fuzzy matches.
        self.assertIn(None, matches)
        for usable_h in (12, 16, 48, 80, 240, 400):
            ref_rows = reference_overlay_rows(
                matches, x0=20.0, y_top=float(usable_h), usable_h=usable_h
            )
            snap = self.layout.publish(
                anchor_x=20.0,
                anchor_y=float(usable_h),
                bounds_x=0.0,
                bounds_y=0.0,
                bounds_width=800.0,
                bounds_height=float(usable_h),
                min_width=260.0,
                max_rows=12,
                entries=matches,
                measure=measure_7px,
                highlighted_index=4,  # lands on divider when 4+ items precede it
                clamp_highlight=True,
            )
            self.assertEqual(snap.visible_rows, len(ref_rows))
            items = snap.read_items()
            row_items = [
                it for it in items if it["kind"] == native_completion.ITEM_ROW
            ]
            self.assertEqual(len(row_items), len(ref_rows))
            for it, (ref_name, ref_y) in zip(row_items, ref_rows):
                self.assertEqual(snap.entry_names[it["index"]], ref_name)
                self.assertEqual(it["rect"][1], float(ref_y))
                self.assertEqual(it["rect"][3], float(ref_y + cmdbar.LINE_H))
                self.assertEqual(it["rect"][0], 20.0)
                self.assertEqual(it["rect"][2], 280.0)
            if ref_rows:
                # Trailing divider must never remain visible.
                self.assertIsNotNone(snap.entry_names[row_items[-1]["index"]])
                # Highlighted index must never point at a divider.
                self.assertIsNotNone(snap.highlighted_name)

    def test_explicit_host_width_measurement_and_auto_width(self):
        entries = ["Line", None, "VeryLongCommandNameForMeasurement"]
        # Longest = 33 chars * 7px = 231px; pad_x = 12 -> 231 + 24 = 255 < min_width 260
        s1 = self.layout.publish(
            anchor_x=10.0,
            anchor_y=300.0,
            bounds_width=800.0,
            bounds_height=300.0,
            min_width=260.0,
            max_width=420.0,
            entries=entries,
            measure=measure_7px,
            auto_width=True,
        )
        self.assertEqual(s1.effective_width, 260.0)

        # Longer entry: 50 chars * 7px = 350px + 24px = 374px (> 260, <= 420)
        long_name = "A" * 50
        s2 = self.layout.publish(
            anchor_x=10.0,
            anchor_y=300.0,
            bounds_width=800.0,
            bounds_height=300.0,
            min_width=260.0,
            max_width=420.0,
            entries=["Line", long_name],
            measure=measure_7px,
            auto_width=True,
        )
        self.assertEqual(s2.effective_width, 374.0)
        self.assertEqual(s2.popup_rect, (10.0, 268.0, 384.0, 300.0))

        # Capped at max_width=420 when label exceeds max_width
        huge_name = "B" * 80
        s3 = self.layout.publish(
            anchor_x=10.0,
            anchor_y=300.0,
            bounds_width=800.0,
            bounds_height=300.0,
            min_width=260.0,
            max_width=420.0,
            entries=[huge_name],
            measure=measure_7px,
            auto_width=True,
        )
        self.assertEqual(s3.effective_width, 420.0)

        # Missing explicit measure callback with auto_width=True raises ValueError
        with self.assertRaises(ValueError):
            self.layout.publish(
                anchor_x=10.0,
                anchor_y=300.0,
                bounds_width=800.0,
                bounds_height=300.0,
                entries=entries,
                measure=None,
                auto_width=True,
            )

    def test_resize_dpi_clipping_scroll_and_stale_snapshot_rejection(self):
        entries = ["Alpha", None, "Beta", "Gamma", None, "Delta", "Epsilon"]
        # Narrow container [0, 0, 180, 68], anchor=(40, 68) -> right edge clipped at 180!
        # usable_h = 68 -> floor(68/16) = 4 rows fit; slice [0..4] = [Alpha, None, Beta, Gamma]
        s1 = self.layout.publish(
            anchor_x=40.0,
            anchor_y=68.0,
            bounds_width=180.0,
            bounds_height=68.0,
            scale=1.0,
            scale_metrics=True,
            max_rows=12,
            scroll_offset=0,
            highlighted_index=1,  # divider -> nudges forward to Beta (index 2)
            entries=entries,
            measure=measure_7px,
        )
        self.assertEqual(s1.revision, 1)
        self.assertEqual(s1.max_rows_fit, 4)
        self.assertEqual(s1.max_scroll, 3)
        self.assertEqual(s1.visible_rows, 4)
        self.assertEqual(s1.highlighted_index, 2)
        self.assertEqual(s1.highlighted_name, "Beta")
        self.assertEqual(s1.popup_rect, (40.0, 4.0, 180.0, 68.0))

        items1 = s1.read_items()
        rows1 = [it for it in items1 if it["kind"] == native_completion.ITEM_ROW]
        self.assertEqual(len(rows1), 4)
        self.assertTrue(all(it["flags"] & native_completion.ITEM_FLAG_CLIPPED for it in rows1))

        # Clipped pointer boundaries: 179.999 hits Alpha; 180.0 (inside unclipped 300) is HIT_OUTSIDE!
        h_in = s1.hit(179.999, 60.0)
        self.assertEqual(h_in["kind"], native_completion.HIT_ROW)
        self.assertEqual(h_in["name"], "Alpha")
        h_clip_edge = s1.hit(180.0, 60.0)
        self.assertEqual(h_clip_edge["kind"], native_completion.HIT_OUTSIDE)
        self.assertFalse(h_clip_edge["inside"])
        # Divider consumes click (inside=True, name=None)
        h_div = s1.hit(100.0, 44.0)
        self.assertEqual(h_div["kind"], native_completion.HIT_DIVIDER)
        self.assertTrue(h_div["inside"])
        self.assertIsNone(h_div["name"])

        # DPI change to 2.0 + resize + scroll clamp -> revision 2; s1 rejected as stale!
        s2 = self.layout.publish(
            anchor_x=40.0,
            anchor_y=200.0,
            bounds_width=600.0,
            bounds_height=200.0,
            scale=2.0,
            scale_metrics=True,
            max_rows=12,
            scroll_offset=999,
            highlighted_index=10,
            entries=entries,
            measure=measure_7px,
            clamp_x=True,
        )
        self.assertEqual(s2.revision, 2)
        self.assertEqual(s2.effective_scale, 2.0)
        self.assertEqual(s2.effective_line_h, 32.0)
        self.assertEqual(s2.effective_width, 520.0)
        self.assertEqual(s2.max_rows_fit, 6)
        self.assertEqual(s2.max_scroll, 1)
        self.assertEqual(s2.scroll_offset, 1)
        self.assertEqual(s2.highlighted_name, "Epsilon")

        with self.assertRaises(native_completion.StaleSnapshotError):
            s1.read_items()
        with self.assertRaises(native_completion.StaleSnapshotError):
            s1.hit(50.0, 50.0)

        # Non-finite pointer rejected cleanly
        with self.assertRaises(ValueError):
            s2.hit(math.nan, 10.0)

        # Negative unsigned counts rejected cleanly before FFI wraparound
        for kwargs in ({"max_rows": -1}, {"scroll_offset": -1}):
            with self.assertRaises(ValueError):
                self.layout.publish(
                    anchor_x=0.0,
                    anchor_y=200.0,
                    bounds_width=600.0,
                    bounds_height=200.0,
                    **kwargs,
                )

        # Out-of-range / wraparound integers rejected cleanly before ctypes packing
        for kwargs in (
            {"max_rows": (1 << 64) + 12},
            {"scroll_offset": 1 << 64},
            {"highlighted_index": 1 << 63},
        ):
            with self.assertRaises(OverflowError):
                self.layout.publish(
                    anchor_x=0.0,
                    anchor_y=200.0,
                    bounds_width=600.0,
                    bounds_height=200.0,
                    **kwargs,
                )

        # Entry limit enforced before invoking host measure callback
        measured = []
        with self.assertRaises(OverflowError):
            self.layout.publish(
                anchor_x=0.0,
                anchor_y=200.0,
                bounds_width=600.0,
                bounds_height=200.0,
                entries=(f"Cmd{i}" for i in range(5000)),
                measure=lambda s: measured.append(s) or 7.0 * len(s),
            )
        self.assertEqual(measured, [])

        # Snapshot fields are read-only (revision cannot be swapped onto old label map)
        with self.assertRaises(AttributeError):
            s2.revision = 1

    def test_draw_hit_identity_and_empty_popup(self):
        # Empty entry list produces no popup_rect and hits HIT_OUTSIDE
        empty_snap = self.layout.publish(
            anchor_x=10.0,
            anchor_y=300.0,
            bounds_width=800.0,
            bounds_height=300.0,
            entries=[],
        )
        self.assertEqual(empty_snap.visible_rows, 0)
        self.assertEqual(empty_snap.popup_rect, (0.0, 0.0, 0.0, 0.0))
        self.assertEqual(empty_snap.highlighted_index, -1)
        self.assertEqual(empty_snap.hit(20.0, 290.0)["kind"], native_completion.HIT_OUTSIDE)

        # Populated snapshot: every drawn item matches hit() identically
        entries = ["Box", "Cone", None, "Sphere"]
        snap = self.layout.publish(
            anchor_x=25.0,
            anchor_y=300.0,
            bounds_width=800.0,
            bounds_height=300.0,
            entries=entries,
            measure=measure_7px,
        )
        items = snap.read_items()
        for idx, item in enumerate(items):
            if item["kind"] != native_completion.ITEM_ROW:
                continue
            cx = (item["rect"][0] + item["rect"][2]) * 0.5
            cy = (item["rect"][1] + item["rect"][3]) * 0.5
            hit = snap.hit(cx, cy)
            self.assertEqual(hit["item_index"], idx)
            self.assertEqual(hit["rect"], item["rect"])
            if item["flags"] & native_completion.ITEM_FLAG_CLICKABLE:
                self.assertEqual(hit["kind"], native_completion.HIT_ROW)
                self.assertEqual(hit["name"], entries[item["index"]])
            else:
                self.assertEqual(hit["kind"], native_completion.HIT_DIVIDER)
                self.assertIsNone(hit["name"])

    def test_redraw_layout_micro_benchmark(self):
        entries = ["Circle", "Cone", "Copy", "Curve", None, "Arc", "Array", "Cylinder"]
        iterations = 1000
        t0 = time.perf_counter()
        for i in range(iterations):
            snap = self.layout.publish(
                anchor_x=16.0,
                anchor_y=500.0,
                bounds_width=800.0 + (i % 50),
                bounds_height=500.0,
                scale=1.0,
                max_rows=12,
                scroll_offset=i % 2,
                highlighted_index=i % len(entries),
                entries=entries,
                measure=measure_7px,
                auto_width=True,
            )
            items = snap.read_items()
            hit = snap.hit(30.0, 490.0)
            self.assertGreater(len(items), 2)
            self.assertTrue(hit["inside"])
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        print(
            f"[bench] {iterations} completion publish+read+hit cycles: "
            f"{elapsed_ms:.2f} ms ({elapsed_ms / iterations:.4f} ms/frame)"
        )


if __name__ == "__main__":
    unittest.main()
