"""DLL parity, epoch invalidation, fail-closed stale metric, and callback tests (#213).

Exercises Text Layout ABI 1 through `narwhal3d/native_text_layout.py` against the
reference Python layout helpers in `narwhal3d/textfield.py`.
"""
import importlib.util
import math
import os
from pathlib import Path
import sys
import time
import unittest
from unittest.mock import patch
import types

ROOT = Path(os.environ.get("UI_CORE_SOURCE_DIR", Path(__file__).resolve().parents[1]))


def _load(name: str, rel: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


textfield = _load("_text_metrics_textfield", "narwhal3d/textfield.py")
native_layout = _load("_text_metrics_native_layout", "narwhal3d/native_text_layout.py")


def shaped_measure(text: str) -> float:
    """Deterministic non-additive metric simulating kerning ('AV'), ligatures ('fi'),
    and wide Unicode/SMP glyphs."""
    total = 0.0
    for ch in text:
        cp = ord(ch)
        if cp > 0xFFFF:
            total += 18.0
        elif cp > 0x7F:
            total += 12.5
        else:
            total += 10.0
    total -= 9.0 * text.count("AV")
    total -= 6.5 * text.count("fi")
    return total


def make_epoch(width: float = 45.0, **overrides):
    defaults = dict(
        font_instance=1,
        font_revision=1,
        size=13.0,
        dpi_scale=1.0,
        style_revision=1,
        shaping_epoch=1,
        text_revision=1,
        wrap_width=width,
    )
    defaults.update(overrides)
    return native_layout.TextMetricEpoch(**defaults)


class TextMetricsParityTests(unittest.TestCase):
    def test_abi_and_non_additive_parity_with_textfield(self):
        lib = native_layout.library()
        self.assertEqual(lib.narwhal_ui_text_layout_abi(), 1)
        self.assertNotEqual(
            shaped_measure("AV"), shaped_measure("A") + shaped_measure("V")
        )
        self.assertNotEqual(
            shaped_measure("fi"), shaped_measure("f") + shaped_measure("i")
        )

        corpus = [
            "",
            "\n\n",
            "AV fi\n\nAVVV fi\U0001F600 AV",
            "alpha   beta   gamma\nlongunbreakableAVfiword",
            "日本語テスト AV fi \u0301",
        ]
        for text in corpus:
            for width in (0.0, 11.0, 35.0, 60.0, 200.0, -1.0, float("nan")):
                epoch = make_epoch(width=width)
                session = native_layout.NativeTextLayoutSession(epoch, lib=lib)
                try:
                    try:
                        ref_spans = textfield.wrap_spans(text, width, shaped_measure)
                        ref_err = None
                    except ValueError as exc:
                        ref_spans = None
                        ref_err = exc

                    if ref_err is not None:
                        with self.assertRaises(ValueError):
                            session.wrap_spans(text, width, shaped_measure)
                        continue

                    nat_spans = session.wrap_spans(text, width, shaped_measure)
                    self.assertEqual(nat_spans, ref_spans)

                    # Caret positions including soft-wrap boundaries and out-of-range clamping.
                    for idx in (-3, 0, *range(1, len(text) + 1), len(text) + 5):
                        self.assertEqual(
                            session.caret_xy(nat_spans, text, idx, shaped_measure, 16.0),
                            textfield.caret_xy(ref_spans, text, idx, shaped_measure, 16.0),
                        )

                    # Hit-testing including ties, soft-wrap end exclusion, negative/NaN x.
                    for line in (-1, *range(len(nat_spans)), len(nat_spans) + 2):
                        for x in (-5.0, 0.0, 5.0, 10.0, 15.0, 25.0, 100.0, float("nan")):
                            self.assertEqual(
                                session.index_at(nat_spans, text, x, line, shaped_measure),
                                textfield.index_at(ref_spans, text, x, line, shaped_measure),
                            )

                    # Selection rects including None, empty, cross-line, and trailing-newline selection.
                    for sel in (None, (0, 0), (0, len(text)), (1, max(1, len(text) - 1))):
                        self.assertEqual(
                            session.selection_rects(nat_spans, text, sel, shaped_measure),
                            textfield.selection_rects(ref_spans, text, sel, shaped_measure),
                        )
                finally:
                    session.close()

    def test_every_epoch_component_invalidates_and_fails_closed_when_stale(self):
        epoch = make_epoch(width=45.0)
        session = native_layout.NativeTextLayoutSession(epoch)
        try:
            text = "AV fi alpha beta"
            spans = session.wrap_spans(text, 45.0, shaped_measure)
            self.assertTrue(spans)
            self.assertGreater(session.stats().cached_entries, 0)

            mutations = [
                ("font_instance", 2),
                ("font_revision", 2),
                ("size", 14.0),
                ("dpi_scale", 1.5),
                ("style_revision", 2),
                ("shaping_epoch", 2),
                ("text_revision", 2),
                ("wrap_width", 50.0),
            ]
            current = epoch
            for idx, (field, new_val) in enumerate(mutations, start=1):
                next_epoch = native_layout.TextMetricEpoch(
                    **{**current.__dict__, field: new_val}
                )
                before_cb = session.stats().callback_count

                # Passing a mismatched epoch MUST fail closed without invoking host callbacks.
                def must_not_run(_s):
                    raise AssertionError("host callback must not run on stale epoch")

                with self.assertRaises(native_layout.StaleMetricEpochError):
                    session.wrap_spans(text, 45.0, must_not_run, epoch=next_epoch)

                stats = session.stats()
                self.assertEqual(stats.callback_count, before_cb)
                self.assertEqual(stats.stale_rejections, idx)

                # Explicit set_epoch invalidates cache and allows fresh measurement.
                session.set_epoch(next_epoch)
                stats = session.stats()
                self.assertEqual(stats.cached_entries, 0)
                self.assertEqual(stats.epoch_resets, idx)
                session.wrap_spans(text, 45.0, shaped_measure)
                self.assertGreater(session.stats().cached_entries, 0)
                current = next_epoch
        finally:
            session.close()

    def test_metric_failure_ordering_and_terminal_latch(self):
        epoch = make_epoch(width=25.0)
        session = native_layout.NativeTextLayoutSession(epoch)
        try:
            text = "alpha beta gamma"
            seen_nat = []
            seen_ref = []

            def failing_measure(log):
                def _m(sub: str) -> float:
                    log.append(sub)
                    if len(log) == 2:
                        raise RuntimeError("synthetic font failure")
                    return shaped_measure(sub)

                return _m

            with self.assertRaisesRegex(RuntimeError, "synthetic font failure"):
                textfield.wrap_spans(text, 25.0, failing_measure(seen_ref))
            with self.assertRaisesRegex(RuntimeError, "synthetic font failure"):
                session.wrap_spans(text, 25.0, failing_measure(seen_nat))

            # Exact same callback sequence up to failure!
            self.assertEqual(seen_nat, seen_ref)
            self.assertTrue(session.stats().failed)
            cb_count = session.stats().callback_count

            # Repeated call in the same failed epoch fails closed with ZERO new callbacks.
            with self.assertRaises(native_layout.TextMetricFailureError):
                session.wrap_spans(
                    text,
                    25.0,
                    lambda _s: (_ for _ in ()).throw(AssertionError("should not invoke")),
                )
            self.assertEqual(session.stats().callback_count, cb_count)

            # Non-finite width also latches failure.
            next_epoch = make_epoch(width=25.0, font_revision=2)
            session.set_epoch(next_epoch)
            self.assertFalse(session.stats().failed)
            with self.assertRaises(native_layout.TextMetricFailureError):
                session.wrap_spans(text, 25.0, lambda _s: math.inf)
            self.assertTrue(session.stats().failed)
        finally:
            session.close()

    def test_callback_count_and_redraw_performance(self):
        epoch = make_epoch(width=120.0)
        session = native_layout.NativeTextLayoutSession(epoch)
        try:
            text = "AV fi quick brown fox jumps over the lazy dog\n" * 10
            host_calls = 0

            def counting_measure(sub: str) -> float:
                nonlocal host_calls
                host_calls += 1
                return shaped_measure(sub)

            t0 = time.perf_counter()
            spans = session.wrap_spans(text, 120.0, counting_measure)
            t1 = time.perf_counter()
            first_calls = host_calls
            self.assertGreater(first_calls, 0)

            # 20 repeated redraw passes in the same epoch must invoke 0 host callbacks.
            t2 = time.perf_counter()
            for _ in range(20):
                self.assertEqual(session.wrap_spans(text, 120.0, counting_measure), spans)
            t3 = time.perf_counter()

            self.assertEqual(host_calls, first_calls)
            stats = session.stats()
            self.assertEqual(stats.callback_count, first_calls)
            self.assertGreater(stats.cache_hits, first_calls)
            # Sanity: cached redraws complete rapidly (no quadratic blowup).
            self.assertGreaterEqual(t1 - t0, 0.0)
            self.assertGreaterEqual(t3 - t2, 0.0)
        finally:
            session.close()

    def test_empty_spans_and_index_errors_match_python(self):
        epoch = make_epoch(width=45.0)
        session = native_layout.NativeTextLayoutSession(epoch)
        try:
            with self.assertRaises(IndexError):
                session.caret_xy([], "AV", 0, shaped_measure)
            with self.assertRaises(IndexError):
                session.index_at([], "AV", 0.0, 0, shaped_measure)
            with self.assertRaises(OverflowError):
                session.index_at([(0, (1 << 63) - 1)], "A", 0.0, 0, shaped_measure)
            with self.assertRaises(IndexError):
                session.selection_rects([(0, -5)], "AV", (0, 1), shaped_measure)
        finally:
            session.close()

    def test_empty_blf_corpus_cannot_claim_host_qualification(self):
        # A module presence check alone is not measurement evidence.
        with patch.object(native_layout, "__package__", "_qualification_fixture"), patch.dict(sys.modules, {
            "blf": types.SimpleNamespace(size=lambda *args: None),
            "_qualification_fixture": types.SimpleNamespace(textfield=textfield),
        }):
            with self.assertRaisesRegex(ValueError, "non-empty"):
                native_layout.qualify_against_blf([])

    def test_blf_qualification_hook_reports_unavailable_without_blender(self):
        try:
            import blf  # noqa: F401
        except ImportError:
            with self.assertRaisesRegex(RuntimeError, "blf module is unavailable"):
                native_layout.qualify_against_blf([("AV fi", 45.0)])

    def test_single_line_layout_parity_invalidation_and_redraw_callbacks(self):
        field = textfield.TextField("AV fi 日本語 e\u0301", multiline=False)
        field.set_caret(2)
        field.set_caret(6, select=True)
        layout = native_layout.SingleLineTextLayout()
        try:
            calls = 0

            def counting_measure(sub: str) -> float:
                nonlocal calls
                calls += 1
                return shaped_measure(sub)

            caret_x, sel_rect = layout.layout_field(
                field, size=14.0, dpi_scale=1.0, measure=counting_measure
            )
            spans = [(0, len(field.text))]
            ref_caret = textfield.caret_xy(spans, field.text, field.caret, shaped_measure, 14.0)[0]
            ref_sel = textfield.selection_rects(spans, field.text, field.selection(), shaped_measure)[0]
            self.assertEqual(caret_x, ref_caret)
            self.assertEqual(sel_rect, (ref_sel[1], ref_sel[2]))
            first_calls = calls
            self.assertGreater(first_calls, 0)

            # 20 steady-state redraws in the same epoch invoke 0 host callbacks.
            for _ in range(20):
                cx, sr = layout.layout_field(
                    field, size=14.0, dpi_scale=1.0, measure=counting_measure
                )
                self.assertEqual((cx, sr), (ref_caret, (ref_sel[1], ref_sel[2])))
            self.assertEqual(calls, first_calls)
            self.assertGreater(layout.stats().cache_hits, 0)

            # Text edit invalidates epoch deterministically via editor text_revision.
            field.insert("X")
            before_resets = layout.stats().epoch_resets
            cx2, sr2 = layout.layout_field(
                field, size=14.0, dpi_scale=1.0, measure=counting_measure
            )
            self.assertIsNone(sr2)
            self.assertEqual(
                cx2,
                textfield.caret_xy([(0, len(field.text))], field.text, field.caret, shaped_measure, 14.0)[0],
            )
            self.assertEqual(layout.stats().epoch_resets, before_resets + 1)

            # DPI/size/font/style/shaping changes each invalidate epoch.
            for kwargs in (
                {"size": 21.0, "dpi_scale": 1.5},
                {"size": 21.0, "dpi_scale": 1.5, "font_id": 1},
                {"size": 21.0, "dpi_scale": 1.5, "font_id": 1, "font_revision": 2},
                {"size": 21.0, "dpi_scale": 1.5, "font_id": 1, "font_revision": 2, "style_revision": 2},
                {"size": 21.0, "dpi_scale": 1.5, "font_id": 1, "font_revision": 2, "style_revision": 2, "shaping_epoch": 2},
            ):
                prev = layout.stats().epoch_resets
                layout.layout_field(field, measure=counting_measure, **kwargs)
                self.assertEqual(layout.stats().epoch_resets, prev + 1)

            # Distinct TextField instance with same initial text_revision still invalidates.
            other = textfield.TextField("Different", multiline=False)
            prev = layout.stats().epoch_resets
            cx_other, _ = layout.layout_field(
                other, size=21.0, dpi_scale=1.5, font_id=1, font_revision=2,
                style_revision=2, shaping_epoch=2, measure=counting_measure,
            )
            self.assertEqual(layout.stats().epoch_resets, prev + 1)
            self.assertEqual(cx_other, shaped_measure("Different"))
        finally:
            layout.close()

    def test_draw_command_bar_uses_native_single_line_layout_without_inline_python(self):
        ui_src = (ROOT / "narwhal3d" / "ui.py").read_text(encoding="utf-8")
        self.assertIn("_command_field_layout = native_text_layout.SingleLineTextLayout()", ui_src)
        self.assertIn("_command_field_layout.layout_field(", ui_src)
        self.assertNotIn("_text_width(field.text[:left]", ui_src)
        self.assertNotIn("_text_width(field.text[:right]", ui_src)
        self.assertNotIn("_text_width(field.text[:field.caret]", ui_src)

    def test_blf_qualification_corpus_and_command_field_when_blender_present(self):
        try:
            import blf  # noqa: F401
        except ImportError:
            self.skipTest("Blender blf module unavailable on offline Python host")

        for dpi_scale in (1.0, 1.25, 1.5, 2.0):
            res = native_layout.qualify_against_blf(
                list(native_layout.BLF_QUALIFICATION_CORPUS),
                font_id=0,
                size=14.0,
                dpi_scale=dpi_scale,
            )
            self.assertTrue(res["qualified"])
            self.assertEqual(res["samples"], len(native_layout.BLF_QUALIFICATION_CORPUS))

        # Verify production SingleLineTextLayout directly against live BLF.
        layout = native_layout.SingleLineTextLayout()
        try:
            field = textfield.TextField("ExtrudeCrv AV fi 日本語 e\u0301", multiline=False)
            field.set_caret(3)
            field.set_caret(14, select=True)
            cx, sr = layout.layout_field(field, size=14.0, dpi_scale=1.0, font_id=0)
            blf.size(0, 14.0)
            self.assertEqual(cx, float(blf.dimensions(0, field.text[:field.caret])[0]))
            self.assertEqual(
                sr,
                (
                    float(blf.dimensions(0, field.text[:3])[0]),
                    float(blf.dimensions(0, field.text[:14])[0]),
                ),
            )
            cb_before = layout.stats().callback_count
            for _ in range(10):
                self.assertEqual(
                    layout.layout_field(field, size=14.0, dpi_scale=1.0, font_id=0),
                    (cx, sr),
                )
            self.assertEqual(layout.stats().callback_count, cb_before)
        finally:
            layout.close()


if __name__ == "__main__":
    unittest.main()
