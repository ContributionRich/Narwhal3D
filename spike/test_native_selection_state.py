"""Python-to-DLL integration tests for Rust-backed ``narwhal3d.selection_state``."""
from __future__ import annotations

import gc
import importlib.util
import os
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))


def _load_selection_state():
    mod_name = "narwhal3d.selection_state"
    existing = sys.modules.get(mod_name)
    if existing is not None:
        return existing
    spec = importlib.util.spec_from_file_location(
        mod_name, ROOT / "narwhal3d" / "selection_state.py"
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules[mod_name] = module
    spec.loader.exec_module(module)
    return module


selection_state = _load_selection_state()


class _FakeModel:
    """Minimal weak-referenceable model stand-in."""


class NativeSelectionStateTests(unittest.TestCase):
    def setUp(self):
        selection_state.clear_all()

    def tearDown(self):
        selection_state.clear_all()

    def test_two_commands_reset_batch_and_empty_command_keeps_previous_batch(self):
        m = _FakeModel()
        self.assertEqual(selection_state.last_batch(m), [])
        self.assertEqual(selection_state.last_created(m), [])

        selection_state.begin_command(m)
        selection_state.record_created(m, "Rect1")
        selection_state.record_created(m, "Rect2")
        selection_state.record_created(m, "Rect1")  # dedup preserves order
        self.assertEqual(selection_state.last_batch(m), ["Rect1", "Rect2"])
        self.assertEqual(selection_state.last_created(m), ["Rect1", "Rect2"])

        # Second command resets batch lazily on first record_created.
        selection_state.begin_command(m)
        self.assertEqual(selection_state.last_batch(m), ["Rect1", "Rect2"])
        selection_state.record_created(m, "Line1")
        self.assertEqual(selection_state.last_batch(m), ["Line1"])
        self.assertEqual(selection_state.last_created(m), ["Rect1", "Rect2", "Line1"])

        # Third command creates nothing -> previous batch is retained.
        selection_state.begin_command(m)
        self.assertEqual(selection_state.last_batch(m), ["Line1"])

    def test_selection_changed_and_empty_selection_preserve_sel_prev(self):
        m = _FakeModel()
        self.assertIsNone(selection_state.previous_selection(m))
        self.assertEqual(selection_state.current_selection(m), [])

        selection_state.selection_changed(m, ["L1", "L2"])
        self.assertEqual(selection_state.current_selection(m), ["L1", "L2"])
        self.assertEqual(selection_state.previous_selection(m), [])

        selection_state.selection_changed(m, ["L3"])
        self.assertEqual(selection_state.current_selection(m), ["L3"])
        self.assertEqual(selection_state.previous_selection(m), ["L1", "L2"])

        # Empty selection change does NOT erase SelPrev: ["L3"] moves into SelPrev.
        selection_state.selection_changed(m, [])
        self.assertEqual(selection_state.current_selection(m), [])
        self.assertEqual(selection_state.previous_selection(m), ["L3"])

    def test_selection_stamp_identity_changes_on_every_selection_changed(self):
        m = _FakeModel()
        s0 = selection_state.selection_stamp(m)
        self.assertIs(selection_state.selection_stamp(m), s0)

        selection_state.selection_changed(m, ["A"])
        s1 = selection_state.selection_stamp(m)
        self.assertIsNot(s1, s0)
        self.assertIs(selection_state.selection_stamp(m), s1)

        # Same-membership reapplication still advances generation and mints a new stamp.
        selection_state.selection_changed(m, ["A"])
        s2 = selection_state.selection_stamp(m)
        self.assertIsNot(s2, s1)
        self.assertIs(selection_state.selection_stamp(m), s2)

    def test_per_document_isolation_and_clear_and_gc(self):
        m1 = _FakeModel()
        m2 = _FakeModel()

        selection_state.begin_command(m1)
        selection_state.record_created(m1, "M1_A")
        selection_state.selection_changed(m1, ["M1_A"])
        selection_state.selection_changed(m1, [])

        selection_state.begin_command(m2)
        selection_state.record_created(m2, "M2_B")
        selection_state.selection_changed(m2, ["M2_B"])

        self.assertEqual(selection_state.last_batch(m1), ["M1_A"])
        self.assertEqual(selection_state.last_batch(m2), ["M2_B"])
        self.assertEqual(selection_state.previous_selection(m1), ["M1_A"])
        self.assertEqual(selection_state.previous_selection(m2), [])

        selection_state.clear(m1)
        self.assertEqual(selection_state.last_batch(m1), [])
        self.assertIsNone(selection_state.previous_selection(m1))
        self.assertEqual(selection_state.last_batch(m2), ["M2_B"])
        self.assertEqual(selection_state.current_selection(m2), ["M2_B"])

        # Dropping a model releases its weak-key entry cleanly on GC.
        ephemeral = _FakeModel()
        selection_state.record_created(ephemeral, "Temp")
        del ephemeral
        gc.collect()
        self.assertEqual(selection_state.last_batch(m2), ["M2_B"])

    def test_remove_created_snapshot_restore_and_created_state(self):
        m = _FakeModel()
        self.assertEqual(selection_state.created_state(m), {})
        self.assertIsNone(selection_state.snapshot_created(m))

        selection_state.begin_command(m)
        snap0 = selection_state.snapshot_created(m)
        self.assertEqual(snap0, {"created": [], "batch": None, "pending_batch": True})
        self.assertEqual(selection_state.created_state(m), {"created": []})

        selection_state.record_created(m, "Curve1")
        selection_state.record_created(m, "Curve2")
        self.assertEqual(
            selection_state.created_state(m),
            {"created": ["Curve1", "Curve2"], "batch": ["Curve1", "Curve2"]},
        )

        selection_state.remove_created(m, ("Curve1",))
        self.assertEqual(selection_state.last_created(m), ["Curve2"])
        self.assertEqual(selection_state.last_batch(m), ["Curve2"])

        selection_state.restore_created(m, snap0)
        self.assertEqual(selection_state.snapshot_created(m), snap0)
        self.assertEqual(selection_state.created_state(m), {"created": []})

        # Restoring None when no selection history exists returns to untracked {}.
        selection_state.restore_created(m, None)
        self.assertEqual(selection_state.created_state(m), {})

    def test_missing_library_fails_closed_with_named_error(self):
        m = _FakeModel()
        saved = os.environ.get("NARWHAL_APPLICATION_CORE")
        try:
            os.environ["NARWHAL_APPLICATION_CORE"] = str(ROOT / "nonexistent_application_core_lib.dll")
            with self.assertRaises(selection_state.SelectionStateUnavailable):
                selection_state.begin_command(m)
            with self.assertRaises(selection_state.SelectionStateUnavailable):
                selection_state.last_batch(m)
            with self.assertRaises(selection_state.SelectionStateUnavailable):
                selection_state.previous_selection(m)
        finally:
            if saved is None:
                os.environ.pop("NARWHAL_APPLICATION_CORE", None)
            else:
                os.environ["NARWHAL_APPLICATION_CORE"] = saved


if __name__ == "__main__":
    unittest.main()
