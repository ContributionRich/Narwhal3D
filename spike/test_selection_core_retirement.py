#!/usr/bin/env python3
"""Adapter-contract and frozen-capture checks for retiring the 4 AABB/rect osnap helpers."""
from __future__ import annotations

import ast
import json
import os
from pathlib import Path
import sys
import types
import unittest

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from narwhal3d import native_selection, osnap  # noqa: E402

CAPTURE_PATH = ROOT / "native/selection_core/tests/data/osnap_aabb_numpy_capture.json"


def _library_path() -> Path:
    if sys.platform == "win32":
        platform_name, target_name, library_name = (
            "windows-x86_64", "x86_64-pc-windows-gnu", "narwhal_selection_core.dll")
    elif sys.platform == "darwin":
        platform_name, target_name, library_name = (
            "darwin-arm64", "aarch64-apple-darwin", "libnarwhal_selection_core.dylib")
    else:
        platform_name, target_name, library_name = (
            "linux-x86_64", "x86_64-unknown-linux-gnu", "libnarwhal_selection_core.so")
    explicit = os.environ.get("NARWHAL_SELECTION_CORE")
    candidates = [
        Path(explicit) if explicit else None,
        ROOT / "artifacts/selection-core" / platform_name / library_name,
        ROOT / "native/selection_core/target" / target_name / "release" / library_name,
        ROOT / "native/selection_core/target/release" / library_name,
    ]
    found = next((p for p in candidates if p is not None and p.is_file()), None)
    if found is None:
        raise RuntimeError("narwhal_selection_core library not found; build it first")
    return found


def _decode_f64(values):
    return np.array([float(v) for v in values], dtype=np.float64)


def _decode_rects(raw):
    return (
        _decode_f64(raw["x0"]),
        _decode_f64(raw["y0"]),
        _decode_f64(raw["x1"]),
        _decode_f64(raw["y1"]),
        np.array(raw["unbounded"], dtype=bool),
        np.array(raw["all_behind"], dtype=bool),
    )


class SelectionCoreRetirementTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.capture = json.loads(CAPTURE_PATH.read_text(encoding="utf-8"))
        cls.lib_path = _library_path()
        os.environ["NARWHAL_SELECTION_CORE"] = str(cls.lib_path)
        native_selection._signature = None
        native_selection._native_binding = None
        native_selection.require()

    def tearDown(self):
        os.environ["NARWHAL_SELECTION_CORE"] = str(self.lib_path)
        native_selection._signature = None
        native_selection._native_binding = None

    def test_retired_helpers_absent_from_osnap_and_ui(self):
        for name in ("boxes_reach", "boxes_screen_rects", "rects_reach", "rects_distance2"):
            self.assertFalse(hasattr(osnap, name), f"osnap.{name} must be retired")
        ui_text = (ROOT / "narwhal3d/ui.py").read_text(encoding="utf-8")
        for needle in (
            "osnap.boxes_reach",
            "osnap.boxes_screen_rects",
            "osnap.rects_reach",
            "osnap.rects_distance2",
            "def _snap_reach_mask",
        ):
            self.assertNotIn(needle, ui_text)

    def test_frozen_numpy_capture_parity(self):
        canon = self.capture["canonical_three"]
        lo = np.array(canon["lower"], dtype=np.float64)
        hi = np.array(canon["upper"], dtype=np.float64)
        m = np.array(canon["matrix"], dtype=np.float64)
        expected_rects = _decode_rects(canon["rects"])
        actual_rects = native_selection.screen_rects_from_aabbs(
            lo, hi, m, canon["width"], canon["height"])
        self.assertIsNotNone(actual_rects)
        for act, exp in zip(actual_rects, expected_rects):
            self.assertTrue(np.array_equal(act, exp))
        self.assertEqual(
            native_selection.reached_aabb_indices(
                lo, hi, m, canon["width"], canon["height"],
                canon["mouse"], canon["radius"], canon["margin"]),
            tuple(canon["reached_indices"]),
        )
        d2 = native_selection.min_screen_rect_distances2(actual_rects, canon["d2_probe_mouse"])
        np.testing.assert_allclose(d2, _decode_f64(canon["d2_probe"]), rtol=0.0, atol=1e-12)

        bnd_rects = _decode_rects(self.capture["boundary_rects"])
        has_extent = np.ones(len(bnd_rects[0]), dtype=bool)
        for case in self.capture["boundary_cases"]:
            actual = native_selection.reached_screen_rect_indices(
                bnd_rects, has_extent, case["mouse"], case["radius"], case["margin"])
            self.assertEqual(actual, tuple(case["reached_indices"]), case["name"])

        for batch_idx, batch in enumerate(self.capture["seeded_batches"]):
            lo = np.array(batch["lower"], dtype=np.float64)
            hi = np.array(batch["upper"], dtype=np.float64)
            m = np.array(batch["matrix"], dtype=np.float64)
            exp_rects = _decode_rects(batch["rects"])
            act_rects = native_selection.screen_rects_from_aabbs(
                lo, hi, m, batch["width"], batch["height"])
            self.assertIsNotNone(act_rects, f"batch {batch_idx}")
            for act, exp in zip(act_rects[:4], exp_rects[:4]):
                np.testing.assert_allclose(act, exp, rtol=1e-12, atol=1e-12, equal_nan=True)
            self.assertTrue(np.array_equal(act_rects[4], exp_rects[4]))
            self.assertTrue(np.array_equal(act_rects[5], exp_rects[5]))
            self.assertEqual(
                native_selection.reached_aabb_indices(
                    lo, hi, m, batch["width"], batch["height"],
                    batch["mouse"], batch["radius"], batch["margin"]),
                tuple(batch["reached_indices"]),
                f"batch {batch_idx}",
            )
            pts = [batch["mouse"], *batch["tips"]]
            act_d2 = native_selection.min_screen_rect_distances2(act_rects, pts)
            exp_d2 = _decode_f64(batch["min_d2"])
            np.testing.assert_allclose(act_d2, exp_d2, rtol=1e-12, atol=1e-12)

    def test_refuses_missing_library_and_stale_exports(self):
        os.environ["NARWHAL_SELECTION_CORE"] = str(ROOT / "does-not-exist-selection-core.bin")
        native_selection._signature = None
        native_selection._native_binding = None
        lo = np.zeros((1, 3), dtype=np.float64)
        m = np.eye(4, dtype=np.float64)
        with self.assertRaises(native_selection.SelectionCoreUnavailable):
            native_selection.reached_aabb_indices(lo, lo, m, 800.0, 600.0, (400.0, 300.0), 10.0)
        rects = (np.zeros(1), np.zeros(1), np.ones(1), np.ones(1),
                 np.zeros(1, dtype=bool), np.zeros(1, dtype=bool))
        with self.assertRaises(native_selection.SelectionCoreUnavailable):
            native_selection.min_screen_rect_distances2(rects, (0.0, 0.0))

        self.assertIn("narwhal_reached_aabb_indices_f64", native_selection._REQUIRED_EXPORTS)
        self.assertIn("narwhal_min_screen_rect_distances2_f64", native_selection._REQUIRED_EXPORTS)

        # Simulated stale binding missing each export must raise SelectionCoreUnavailable.
        stale = (types.SimpleNamespace(), None, None, None, None, Path("stale.so"))
        native_selection._signature = os.environ["NARWHAL_SELECTION_CORE"]
        native_selection._native_binding = stale
        has_extent = np.ones(1, dtype=bool)
        with self.assertRaises(native_selection.SelectionCoreUnavailable):
            native_selection.screen_rects_from_aabbs(lo, lo, m, 800.0, 600.0)
        with self.assertRaises(native_selection.SelectionCoreUnavailable):
            native_selection.reached_screen_rect_indices(rects, has_extent, (0.0, 0.0), 10.0)
        with self.assertRaises(native_selection.SelectionCoreUnavailable):
            native_selection.reached_aabb_indices(lo, lo, m, 800.0, 600.0, (400.0, 300.0), 10.0)
        with self.assertRaises(native_selection.SelectionCoreUnavailable):
            native_selection.min_screen_rect_distances2(rects, (0.0, 0.0))
        with self.assertRaisesRegex(
            native_selection.SelectionCoreUnavailable,
            "narwhal_nearest_projected_sample_f64",
        ):
            native_selection.nearest_projected_sample(lo, m, 800.0, 600.0, (400.0, 300.0))

    def test_fault_on_malformed_native_output(self):
        def bad_aabbs(*args):
            args[-2][0] = 2  # non-boolean unbounded mask
            args[-1][0] = 0
            return 0

        def bad_reached(*args):
            args[-1]._obj.value = 99
            return 0

        def bad_d2(*args):
            args[-1][0] = -1.0
            return 0

        fake_lib = types.SimpleNamespace(
            narwhal_screen_rects_from_aabbs_f64=bad_aabbs,
            narwhal_reached_screen_rect_indices_f64=bad_reached,
            narwhal_reached_aabb_indices_f64=bad_reached,
            narwhal_min_screen_rect_distances2_f64=bad_d2,
        )
        native_selection._signature = os.environ["NARWHAL_SELECTION_CORE"]
        native_selection._native_binding = (fake_lib, None, None, None, None, Path("fake.so"))
        lo = np.zeros((1, 3), dtype=np.float64)
        m = np.eye(4, dtype=np.float64)
        rects = (np.zeros(1), np.zeros(1), np.ones(1), np.ones(1),
                 np.zeros(1, dtype=bool), np.zeros(1, dtype=bool))
        has_extent = np.ones(1, dtype=bool)
        with self.assertRaises(native_selection.SelectionCoreFault):
            native_selection.screen_rects_from_aabbs(lo, lo, m, 800.0, 600.0)
        with self.assertRaises(native_selection.SelectionCoreFault):
            native_selection.reached_screen_rect_indices(rects, has_extent, (0.0, 0.0), 10.0)
        with self.assertRaises(native_selection.SelectionCoreFault):
            native_selection.reached_aabb_indices(lo, lo, m, 800.0, 600.0, (400.0, 300.0), 10.0)
        with self.assertRaises(native_selection.SelectionCoreFault):
            native_selection.min_screen_rect_distances2(rects, (0.0, 0.0))

    def test_unexpected_adapter_error_raises_selection_core_fault(self):
        def boom(*_args):
            raise RuntimeError("simulated adapter bug")

        fake_lib = types.SimpleNamespace(
            narwhal_screen_rects_from_aabbs_f64=boom,
            narwhal_reached_screen_rect_indices_f64=boom,
            narwhal_reached_aabb_indices_f64=boom,
            narwhal_min_screen_rect_distances2_f64=boom,
        )
        native_selection._signature = os.environ["NARWHAL_SELECTION_CORE"]
        native_selection._native_binding = (fake_lib, None, None, None, None, Path("boom.so"))
        lo = np.zeros((1, 3), dtype=np.float64)
        m = np.eye(4, dtype=np.float64)
        rects = (np.zeros(1), np.zeros(1), np.ones(1), np.ones(1),
                 np.zeros(1, dtype=bool), np.zeros(1, dtype=bool))
        has_extent = np.ones(1, dtype=bool)
        with self.assertRaisesRegex(native_selection.SelectionCoreFault, "adapter fault"):
            native_selection.screen_rects_from_aabbs(lo, lo, m, 800.0, 600.0)
        with self.assertRaisesRegex(native_selection.SelectionCoreFault, "adapter fault"):
            native_selection.reached_screen_rect_indices(rects, has_extent, (0.0, 0.0), 10.0)
        with self.assertRaisesRegex(native_selection.SelectionCoreFault, "adapter fault"):
            native_selection.reached_aabb_indices(lo, lo, m, 800.0, 600.0, (400.0, 300.0), 10.0)
        with self.assertRaisesRegex(native_selection.SelectionCoreFault, "adapter fault"):
            native_selection.min_screen_rect_distances2(rects, (0.0, 0.0))

        # Invalid input shapes/types still cleanly return None without calling native code.
        self.assertIsNone(native_selection.reached_aabb_indices(
            "bad-input", lo, m, 800.0, 600.0, (400.0, 300.0), 10.0))
        self.assertIsNone(native_selection.min_screen_rect_distances2(
            ("not-a-float",), (0.0, 0.0)))
        self.assertIsNone(native_selection.min_screen_rect_distances2(
            rects, (0.0, 0.0), indices=[-1]))

    def test_gumball_warm_plan_pane_skips_and_logs_once_when_d2_declined(self):
        ui_path = ROOT / "narwhal3d/ui.py"
        tree = ast.parse(ui_path.read_text(encoding="utf-8"), filename=str(ui_path))
        fn_node = next(
            node for node in tree.body
            if isinstance(node, ast.FunctionDef) and node.name == "_gumball_warm_plan_pane"
        )
        rects = (np.zeros(2), np.zeros(2), np.ones(2), np.ones(2),
                 np.zeros(2, dtype=bool), np.zeros(2, dtype=bool))
        entries = [
            ["ObjA", None, (0.0, 0.0, 0.0), None],
            ["ObjB", None, (1.0, 0.0, 0.0), None],
        ]
        logged = []
        warm_state = {"plans": 0}
        d2_holder = {"value": None}

        fake_native = types.SimpleNamespace(
            min_screen_rect_distances2=lambda _r, _p, _i: d2_holder["value"],
            backend_status=lambda: "declined in test",
        )
        ns = {
            "GUMBALL_WARM_PX": 100.0,
            "_snap_settings": types.SimpleNamespace(radius_px=12.0),
            "_snap_index_entries": lambda: entries,
            "_project_2d": lambda _reg, _rv3d, _pt: (10.0, 10.0),
            "selection_names": lambda: (),
            "_snap_reach": lambda _reg, _rv3d, _m, _r: None,
            "_snap_reach_indices": lambda _e, _r: (0, 1),
            "_snap_boxes": [(None, None, None, None, None, rects)],
            "_gumball_warm_tips": lambda _o, _reg, _rv3d: [],
            "_gumball_warm": warm_state,
            "native_selection": fake_native,
            "app_state": types.SimpleNamespace(log=logged.append),
        }
        exec(compile(ast.Module(body=[fn_node], type_ignores=[]), str(ui_path), "exec"), ns)
        plan_pane = ns["_gumball_warm_plan_pane"]

        seen, todo = {}, []
        plan_pane((0.0, 0.0, 0.0), (None, None), seen, todo)
        self.assertEqual(seen, {})
        self.assertEqual(todo, [])
        self.assertEqual(warm_state["plans"], 0)
        self.assertEqual(len(logged), 1)
        self.assertIn("min_screen_rect_distances2", logged[0])

        # Second declined call must not spam the log.
        plan_pane((0.0, 0.0, 0.0), (None, None), seen, todo)
        self.assertEqual(len(logged), 1)
        self.assertEqual(warm_state["plans"], 0)

        # Recovery resets the log latch and orders todo by distance2.
        d2_holder["value"] = np.array([25.0, 4.0], dtype=np.float64)
        plan_pane((0.0, 0.0, 0.0), (None, None), seen, todo)
        self.assertEqual(warm_state["plans"], 1)
        self.assertFalse(warm_state["d2_declined_logged"])
        self.assertEqual([e[0] for e in todo], ["ObjA", "ObjB"])

    def test_pick_curve_object_prefilters_non_finite_aabbs(self):
        ui_path = ROOT / "narwhal3d/ui.py"
        tree = ast.parse(ui_path.read_text(encoding="utf-8"), filename=str(ui_path))
        fn_node = next(
            node for node in tree.body
            if isinstance(node, ast.FunctionDef) and node.name == "pick_curve_object"
        )
        identity = np.eye(4, dtype=np.float64)
        pick_lo = np.array([
            [np.nan, 0.0, 0.0],
            [0.8, 0.8, 0.0],
            [-0.2, -0.2, 0.0],
            [0.0, 0.0, 0.0],
        ], dtype=np.float64)
        pick_hi = np.array([
            [0.1, 0.1, 0.0],
            [0.9, 0.9, 0.0],
            [0.2, 0.2, 0.0],
            [0.1, np.inf, 0.0],
        ], dtype=np.float64)
        # Without pre-filtering, a single non-finite box causes the native batch to decline.
        self.assertIsNone(native_selection.reached_aabb_indices(
            pick_lo, pick_hi, identity, 800.0, 600.0,
            (400.0, 300.0), 12.0, osnap.RECT_MARGIN_PX))

        hit_lines = np.array([[[-0.2, 0.0, 0.0], [0.2, 0.0, 0.0]]], dtype=np.float32)
        far_lines = np.array([[[0.8, 0.8, 0.0], [0.9, 0.9, 0.0]]], dtype=np.float32)
        state = {
            "hidden": frozenset(),
            "dirty": frozenset(),
            "pick_names": ["NanBoxCurve", "FarCurve", "ValidHitCurve", "InfBoxCurve"],
            "pick_lo": pick_lo,
            "pick_hi": pick_hi,
            "recs": {
                "NanBoxCurve": {"n": 1, "lines": hit_lines},
                "FarCurve": {"n": 1, "lines": far_lines},
                "ValidHitCurve": {"n": 1, "lines": hit_lines},
                "InfBoxCurve": {"n": 1, "lines": hit_lines},
            },
        }
        ns = {
            "CURVE_PICK_PX": 12.0,
            "_curve_sync": lambda: state,
            "_unpickable_names_cached": lambda: frozenset(),
            "native_selection": native_selection,
            "osnap": osnap,
        }
        exec(compile(ast.Module(body=[fn_node], type_ignores=[]), str(ui_path), "exec"), ns)
        pick_curve_object = ns["pick_curve_object"]
        space = types.SimpleNamespace(
            region_3d=types.SimpleNamespace(perspective_matrix=identity))
        region = types.SimpleNamespace(width=800, height=600)

        self.assertEqual(
            pick_curve_object(None, space, region, 400.0, 300.0),
            "ValidHitCurve",
        )

        # When every box is non-finite, the picker cleanly returns None.
        state["pick_names"] = ["NanBoxCurve", "InfBoxCurve"]
        state["pick_lo"] = pick_lo[[0, 3]]
        state["pick_hi"] = pick_hi[[0, 3]]
        self.assertIsNone(pick_curve_object(None, space, region, 400.0, 300.0))


if __name__ == "__main__":
    unittest.main()
