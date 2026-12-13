#!/usr/bin/env python3
"""Rust-backed DLL/SO parity tests for MCP one-use locally approved viewport sharing.

Exercises the real compiled narwhal_automation library through WorkflowSession
and ModelingReader with a minimal main-thread UI stub (no Blender runtime or
provider network calls required).
"""
import argparse
import ast
import hashlib
import importlib
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
ai = importlib.import_module("narwhal3d.ai_assistant")
ai_modeling = importlib.import_module("narwhal3d.ai_modeling")
automation_tools = importlib.import_module("narwhal3d.automation_tools")

LIBRARY = None
DOC = "0123456789abcdef" * 2
VALID_IMAGE = {
    "kind": "viewport_image",
    "mime_type": "image/jpeg",
    "data": "/9j/QUJDREVGR0hJ",
    "width": 160,
    "height": 120,
    "scope": "active_viewport_only",
    "geometry_validity_verified": False,
}


def make_context(doc=DOC, tag="doc-v1", undo_top_serial=0):
    return {
        "document_session": doc,
        "fingerprint": hashlib.sha256(tag.encode("ascii")).hexdigest(),
        "units": "Millimeters",
        "tolerance": 0.001,
        "command_idle": True,
        "undo_ready": True,
        "layer_available": True,
        "undo_top_serial": undo_top_serial,
    }


class FakeTimers:
    def __init__(self):
        self.callbacks = []

    def register(self, fn, first_interval=0.0):
        if fn not in self.callbacks:
            self.callbacks.append(fn)

    def is_registered(self, fn):
        return fn in self.callbacks

    def unregister(self, fn):
        if fn in self.callbacks:
            self.callbacks.remove(fn)


class FakeUIHarness:
    """Minimal main-thread stub mirroring narwhal3d.ui visual consent hooks."""

    def __init__(self, *, op_return=None):
        self.timers = FakeTimers()
        self.op_calls = 0
        self.modeling_op_calls = 0
        self.op_return = op_return if op_return is not None else {"RUNNING_MODAL"}
        self.module = types.ModuleType("narwhal3d.ui")
        self.module._ai = {"state": ai.AssistantState()}

        def invoke_visual_consent(_mode="INVOKE_DEFAULT"):
            self.op_calls += 1
            return self.op_return

        def invoke_modeling_approval(_mode="INVOKE_DEFAULT"):
            self.modeling_op_calls += 1
            return {"RUNNING_MODAL"}

        narwhal_ops = types.SimpleNamespace(
            ai_visual_consent=invoke_visual_consent,
            ai_modeling_approval=invoke_modeling_approval,
        )
        self.module.bpy = types.SimpleNamespace(
            ops=types.SimpleNamespace(narwhal=narwhal_ops),
            app=types.SimpleNamespace(timers=self.timers),
        )
        # Execute the actual UI glue, not a parallel implementation of its policy.
        # Only Blender scheduling/capture boundaries are stubbed in this offline test.
        tree = ast.parse((ROOT / "narwhal3d/ui.py").read_text())
        hooks = ast.Module(body=[node for node in tree.body if isinstance(node, ast.FunctionDef)
            and node.name in {"_ai_decide_visual", "_ai_finish_visual_capture"}], type_ignores=[])
        self.module.__package__ = "narwhal3d"
        self.module.app_state = types.SimpleNamespace()
        exec(compile(hooks, str(ROOT / "narwhal3d/ui.py"), "exec"), self.module.__dict__)
        self.finish_capture = self.module._ai_finish_visual_capture

    def finish_capture(self):
        return self.module._ai_finish_visual_capture()

    def decide(self, allow):
        return self.module._ai_decide_visual(allow, self.module._ai.get("visual_pending"))


class McpVisualConsentTests(unittest.TestCase):
    def _make_reader(self, ui_harness, scope_check=None):
        orig_init = ai.WorkflowSession.__init__

        def init_with_lib(session_self, state, doc_context, *, allow_reads=False, library_path=None):
            return orig_init(
                session_self,
                state,
                doc_context,
                allow_reads=allow_reads,
                library_path=LIBRARY or library_path,
            )

        with patch.object(ai.WorkflowSession, "__init__", init_with_lib):
            fake_app = types.SimpleNamespace(model=types.SimpleNamespace(file=None))
            reader = ai_modeling.ModelingReader(
                fake_app, "test", DOC, scope_check or (lambda: None)
            )

        def cleanup():
            with patch.dict(sys.modules, {"narwhal3d.ui": ui_harness.module}), patch.object(
                pkg, "ui", ui_harness.module, create=True
            ):
                reader.close()

        self.addCleanup(cleanup)
        return reader

    def test_validate_rejects_paths_urls_and_extra_fields(self):
        harness = FakeUIHarness()
        with patch.dict(sys.modules, {"narwhal3d.ui": harness.module}), patch.object(
            pkg, "ui", harness.module, create=True
        ):
            reader = self._make_reader(harness)
            reader.validate("narwhal.capture_view", {"request_id": "shot_1"})
            reader.validate("narwhal.capture_view_result", {"request_id": "shot_1"})
            for bad in (
                {},
                {"request_id": ""},
                {"request_id": "../secret"},
                {"request_id": "ok", "path": "/tmp/viewport.jpg"},
                {"request_id": "ok", "url": "https://example.com/v.jpg"},
                {"request_id": "ok", "width": 320, "height": 240},
                {"request_id": "ok", "pane": "all"},
            ):
                with self.assertRaises(automation_tools.ReadError):
                    reader.validate("narwhal.capture_view", bad)
                with self.assertRaises(automation_tools.ReadError):
                    reader.validate("narwhal.capture_view_result", bad)
            # Default read-only validator must still refuse capture_view tools.
            for tool in ("narwhal.capture_view", "narwhal.capture_view_result"):
                with self.assertRaises(automation_tools.ReadError):
                    automation_tools.validate_arguments(tool, {"request_id": "shot_1"})

    def test_build_mode_is_not_image_consent_and_one_use_approval_succeeds(self):
        harness = FakeUIHarness()
        ctx = make_context()
        with patch.dict(sys.modules, {"narwhal3d.ui": harness.module}), patch.object(
            pkg, "ui", harness.module, create=True
        ), patch.object(ai_modeling, "context", return_value=ctx), patch.object(
            ai_modeling, "capture_view", return_value=dict(VALID_IMAGE)
        ) as capture_mock:
            reader = self._make_reader(harness)
            # Enable Build mode on the workflow: must NOT auto-approve image sharing.
            reader._workflow._exchange(dict(op="modeling_mode", mode="build"))

            staged = reader.read("narwhal.capture_view", {"request_id": "view_01"})
            self.assertEqual(staged["status"], "awaiting_local_consent")
            self.assertFalse(staged["shared"])
            self.assertEqual(staged["poll_tool"], "narwhal.capture_view_result")
            self.assertEqual(harness.op_calls, 1)
            self.assertFalse(capture_mock.called)

            polled = reader.read("narwhal.capture_view_result", {"request_id": "view_01"})
            self.assertEqual(polled["status"], "awaiting_local_consent")
            self.assertFalse(polled["shared"])

            # Local user approves once -> timer captures and records canonical image.
            self.assertTrue(harness.decide(True))
            self.assertTrue(harness.timers.is_registered(harness.finish_capture))
            harness.finish_capture()
            self.assertEqual(capture_mock.call_count, 1)

            finished = reader.read("narwhal.capture_view_result", {"request_id": "view_01"})
            self.assertEqual(finished["status"], "finished")
            self.assertFalse(finished["result"]["is_error"])
            self.assertEqual(finished["result"]["output"], VALID_IMAGE)

            # Replaying same request_id is refused and does not reopen consent or capture.
            replayed = reader.read("narwhal.capture_view", {"request_id": "view_01"})
            self.assertEqual(replayed["status"], "refused")
            self.assertFalse(replayed["shared"])
            self.assertEqual(harness.op_calls, 1)
            self.assertEqual(capture_mock.call_count, 1)

    def test_decline_and_invalid_image_never_share_and_record_canonical_errors(self):
        harness = FakeUIHarness()
        ctx = make_context()
        with patch.dict(sys.modules, {"narwhal3d.ui": harness.module}), patch.object(
            pkg, "ui", harness.module, create=True
        ), patch.object(ai_modeling, "context", return_value=ctx), patch.object(
            ai_modeling, "capture_view", return_value=dict(VALID_IMAGE, width=321)
        ) as capture_mock:
            reader = self._make_reader(harness)

            # Decline path: never captures.
            reader.read("narwhal.capture_view", {"request_id": "declined_1"})
            self.assertTrue(harness.decide(False))
            self.assertFalse(capture_mock.called)
            res = reader.read("narwhal.capture_view_result", {"request_id": "declined_1"})
            self.assertEqual(res["status"], "finished")
            self.assertTrue(res["result"]["is_error"])
            self.assertEqual(res["result"]["output"]["code"], "viewport_sharing_declined")
            self.assertFalse(res["result"]["output"]["shared"])

            # Invalid image from capture (width=321 > 320): rejected by Rust, never shared.
            reader.read("narwhal.capture_view", {"request_id": "oversized_1"})
            self.assertTrue(harness.decide(True))
            harness.finish_capture()
            self.assertEqual(capture_mock.call_count, 1)
            res = reader.read("narwhal.capture_view_result", {"request_id": "oversized_1"})
            self.assertEqual(res["status"], "finished")
            self.assertTrue(res["result"]["is_error"])
            self.assertEqual(res["result"]["output"]["code"], "invalid_viewport_image")
            self.assertFalse(res["result"]["output"]["shared"])

    def test_actual_hook_rechecks_scope_after_capture_and_rejects_late_result(self):
        harness = FakeUIHarness()
        live = {"value": True}
        def scope():
            if not live["value"]:
                raise ValueError("visual_context_stale")
        def capture(_app):
            live["value"] = False
            return dict(VALID_IMAGE)
        with patch.dict(sys.modules, {"narwhal3d.ui": harness.module}), patch.object(
            pkg, "ui", harness.module, create=True
        ), patch.object(ai_modeling, "context", return_value=make_context()), patch.object(
            ai_modeling, "capture_view", side_effect=capture
        ) as captured:
            reader = self._make_reader(harness, scope)
            reader.read("narwhal.capture_view", {"request_id": "late"})
            self.assertTrue(harness.decide(True))
            harness.finish_capture()
            self.assertEqual(captured.call_count, 1)
            with self.assertRaises(ValueError):
                reader.read("narwhal.capture_view_result", {"request_id": "late"})
            live["value"] = True
            result = reader.read("narwhal.capture_view_result", {"request_id": "late"})
            self.assertTrue(result["result"]["is_error"])
            self.assertFalse(result["result"]["output"]["shared"])
            harness.finish_capture()
            self.assertEqual(captured.call_count, 1)

    def test_document_change_close_and_busy_prevent_stale_or_overlapping_captures(self):
        harness = FakeUIHarness()
        state = {"tag": "doc-v1"}

        def current_ctx(_app, doc):
            return make_context(doc=doc, tag=state["tag"])

        with patch.dict(sys.modules, {"narwhal3d.ui": harness.module}), patch.object(
            pkg, "ui", harness.module, create=True
        ), patch.object(ai_modeling, "context", side_effect=current_ctx), patch.object(
            ai_modeling, "capture_view", return_value=dict(VALID_IMAGE)
        ) as capture_mock:
            reader = self._make_reader(harness)

            # Stage one request, then verify overlapping request returns busy.
            self.assertEqual(
                reader.read("narwhal.capture_view", {"request_id": "stale_1"})["status"],
                "awaiting_local_consent",
            )
            busy = reader.read("narwhal.capture_view", {"request_id": "overlap_1"})
            self.assertEqual(busy["status"], "busy")
            self.assertFalse(busy["shared"])

            # Document changes before user approves -> stale, no capture.
            state["tag"] = "doc-v2"
            self.assertFalse(harness.decide(True))
            self.assertFalse(capture_mock.called)
            res = reader.read("narwhal.capture_view_result", {"request_id": "stale_1"})
            self.assertEqual(res["status"], "finished")
            self.assertEqual(res["result"]["output"]["code"], "visual_context_stale")

            # Reader close cleans up pending visual consent and unregisters capture timer.
            self.assertEqual(
                reader.read("narwhal.capture_view", {"request_id": "close_1"})["status"],
                "awaiting_local_consent",
            )
            self.assertTrue(harness.decide(True))
            self.assertTrue(harness.timers.is_registered(harness.finish_capture))
            reader.close()
            self.assertFalse(harness.timers.is_registered(harness.finish_capture))
            self.assertIsNone(harness.module._ai.get("visual_pending"))
            harness.finish_capture()
            self.assertFalse(capture_mock.called)

    def test_busy_ui_slot_resolves_owned_state_for_modeling_export_and_visual(self):
        harness = FakeUIHarness()
        ctx = make_context()
        box_batch = {
            "label": "part",
            "steps": [
                {
                    "id": "part",
                    "name": "Part",
                    "publish": True,
                    "replace": None,
                    "action": {"op": "box", "origin": [0, 0, 0], "size": [10, 20, 30]},
                }
            ],
        }
        applied_output = {
            "applied": True,
            "undo_serial": 1,
            "objects": [
                {
                    "step": "part",
                    "object_id": "11111111-1111-4111-8111-111111111111",
                    "valid": True,
                    "bounds": [[0.0, 0.0, 0.0], [10.0, 20.0, 30.0]],
                    "solid": True,
                    "airtight": True,
                    "volume": 6000.0,
                }
            ],
        }
        export_args = {
            "object_ids": ["11111111-1111-4111-8111-111111111111"],
            "format": "step",
        }
        with patch.dict(sys.modules, {"narwhal3d.ui": harness.module}), patch.object(
            pkg, "ui", harness.module, create=True
        ), patch.object(ai_modeling, "context", return_value=ctx), patch.object(
            ai_modeling, "capture_view", return_value=dict(VALID_IMAGE)
        ) as capture_mock:
            reader = self._make_reader(harness)
            binding = reader._workflow._binding(DOC)

            # --- Modeling domain ---
            staged_m = reader.read("narwhal.model", {"request_id": "m1", "batch": box_batch})
            self.assertEqual(staged_m["status"], "awaiting_local_review")
            self.assertEqual(harness.modeling_op_calls, 1)
            pending_slot = harness.module._ai["modeling_pending"]
            ticket = pending_slot["descriptor"]["ticket"]

            # Pending repeat while UI slot is busy -> poll_original, zero effects.
            busy_m_pending = reader.read("narwhal.model", {"request_id": "m1", "batch": box_batch})
            self.assertEqual(busy_m_pending["status"], "busy")
            self.assertFalse(busy_m_pending["applied"])
            self.assertEqual(busy_m_pending["recovery_advice"]["action"], "poll_original")
            self.assertEqual(busy_m_pending["recovery_advice"]["request_id"], "m1")
            self.assertFalse(busy_m_pending["recovery_advice"]["may_resubmit"])
            self.assertFalse(busy_m_pending["recovery_advice"]["automatic_retry"])
            self.assertEqual(busy_m_pending["recovery_advice"]["poll_tool"], "narwhal.model_result")
            self.assertEqual(harness.modeling_op_calls, 1)
            self.assertIs(harness.module._ai["modeling_pending"], pending_slot)

            # Genuinely absent ID while UI slot is busy -> retry_after_idle, zero effects.
            busy_m_absent = reader.read("narwhal.model", {"request_id": "m_absent", "batch": box_batch})
            self.assertEqual(busy_m_absent["status"], "busy")
            self.assertEqual(busy_m_absent["recovery_advice"]["action"], "retry_after_idle")
            self.assertEqual(busy_m_absent["recovery_advice"]["request_id"], "m_absent")
            self.assertTrue(busy_m_absent["recovery_advice"]["may_resubmit"])
            self.assertFalse(busy_m_absent["recovery_advice"]["automatic_retry"])
            self.assertEqual(harness.modeling_op_calls, 1)
            with self.assertRaises(automation_tools.ReadError):
                reader.read("narwhal.model_result", {"request_id": "m_absent"})

            # Consumed m1 while an unrelated UI slot (visual_pending) is busy -> poll_original, zero effects.
            harness.module._ai.pop("modeling_pending", None)
            reader._workflow._exchange(
                dict(op="decide_modeling", binding=binding, ticket=ticket, current=ctx, allow=True)
            )
            reader._workflow._exchange(
                dict(op="consume_modeling", binding=binding, ticket=ticket, current=ctx)
            )
            unrelated_slot = {"external": True, "request_id": "unrelated_v"}
            harness.module._ai["visual_pending"] = unrelated_slot
            busy_m_consumed = reader.read("narwhal.model", {"request_id": "m1", "batch": box_batch})
            self.assertEqual(busy_m_consumed["status"], "busy")
            self.assertEqual(busy_m_consumed["recovery_advice"]["action"], "poll_original")
            self.assertEqual(busy_m_consumed["recovery_advice"]["reason"], "consumed_publication_unknown")
            self.assertFalse(busy_m_consumed["recovery_advice"]["may_resubmit"])
            self.assertEqual(harness.modeling_op_calls, 1)
            self.assertEqual(reader.read("narwhal.model_result", {"request_id": "m1"})["status"], "pending")

            # Completed m1 while unrelated UI slot is busy -> done, zero effects.
            reader._workflow._exchange(
                dict(op="modeling_publication", binding=binding, ticket=ticket, output=applied_output, is_error=False)
            )
            busy_m_done = reader.read("narwhal.model", {"request_id": "m1", "batch": box_batch})
            self.assertEqual(busy_m_done["status"], "busy")
            self.assertEqual(busy_m_done["recovery_advice"]["action"], "done")
            self.assertEqual(busy_m_done["recovery_advice"]["request_id"], "m1")
            self.assertFalse(busy_m_done["recovery_advice"]["may_resubmit"])
            self.assertEqual(harness.modeling_op_calls, 1)
            harness.module._ai.pop("visual_pending", None)

            # --- Export domain ---
            staged_e = reader.read("narwhal.export", {"request_id": "e1", "export": export_args})
            self.assertEqual(staged_e["status"], "awaiting_local_destination")
            self.assertEqual(len(harness.timers.callbacks), 1)
            export_cb = reader._export_timer

            # Pending repeat while export slot is busy -> poll_original, zero extra timers.
            busy_e_pending = reader.read("narwhal.export", {"request_id": "e1", "export": export_args})
            self.assertEqual(busy_e_pending["status"], "busy")
            self.assertFalse(busy_e_pending["exported"])
            self.assertEqual(busy_e_pending["recovery_advice"]["action"], "poll_original")
            self.assertEqual(busy_e_pending["recovery_advice"]["request_id"], "e1")
            self.assertFalse(busy_e_pending["recovery_advice"]["may_resubmit"])
            self.assertEqual(busy_e_pending["recovery_advice"]["poll_tool"], "narwhal.export_result")
            self.assertEqual(len(harness.timers.callbacks), 1)

            # Genuinely absent export ID while busy -> retry_after_idle, zero extra timers.
            busy_e_absent = reader.read("narwhal.export", {"request_id": "e_absent", "export": export_args})
            self.assertEqual(busy_e_absent["status"], "busy")
            self.assertEqual(busy_e_absent["recovery_advice"]["action"], "retry_after_idle")
            self.assertTrue(busy_e_absent["recovery_advice"]["may_resubmit"])
            self.assertEqual(len(harness.timers.callbacks), 1)
            with self.assertRaises(automation_tools.ReadError):
                reader.read("narwhal.export_result", {"request_id": "e_absent"})

            # Cross-domain spent ID (m1) passed to export while busy -> NOT retry_after_idle.
            busy_e_cross = reader.read("narwhal.export", {"request_id": "m1", "export": export_args})
            self.assertEqual(busy_e_cross["status"], "busy")
            self.assertFalse(busy_e_cross["recovery_advice"]["may_resubmit"])

            # Consumed e1 while unrelated UI slot (modeling_pending) is busy -> poll_original.
            harness.timers.unregister(export_cb)
            reader._export_timer = None
            harness.module._ai.pop("external_export_pending", None)
            reader._workflow._exchange(
                dict(op="begin_external_export", binding=binding, request_id="e1", current=ctx)
            )
            harness.module._ai["modeling_pending"] = {"external": True}
            busy_e_consumed = reader.read("narwhal.export", {"request_id": "e1", "export": export_args})
            self.assertEqual(busy_e_consumed["status"], "busy")
            self.assertEqual(busy_e_consumed["recovery_advice"]["action"], "poll_original")
            self.assertEqual(busy_e_consumed["recovery_advice"]["reason"], "consumed_publication_unknown")
            self.assertFalse(busy_e_consumed["recovery_advice"]["may_resubmit"])
            self.assertEqual(len(harness.timers.callbacks), 0)

            # Completed e1 while unrelated UI slot is busy -> done.
            reader._workflow._exchange(
                dict(op="finish_external_export", binding=binding, request_id="e1", current=ctx, outcome="exported", file_bytes=512)
            )
            busy_e_done = reader.read("narwhal.export", {"request_id": "e1", "export": export_args})
            self.assertEqual(busy_e_done["status"], "busy")
            self.assertEqual(busy_e_done["recovery_advice"]["action"], "done")
            self.assertFalse(busy_e_done["recovery_advice"]["may_resubmit"])
            self.assertEqual(len(harness.timers.callbacks), 0)
            harness.module._ai.pop("modeling_pending", None)

            # --- Visual domain ---
            staged_v = reader.read("narwhal.capture_view", {"request_id": "v1"})
            self.assertEqual(staged_v["status"], "awaiting_local_consent")
            self.assertEqual(harness.op_calls, 1)

            # Pending repeat while visual slot is busy -> poll_original, zero effects.
            busy_v_pending = reader.read("narwhal.capture_view", {"request_id": "v1"})
            self.assertEqual(busy_v_pending["status"], "busy")
            self.assertFalse(busy_v_pending["shared"])
            self.assertEqual(busy_v_pending["recovery_advice"]["action"], "poll_original")
            self.assertEqual(busy_v_pending["recovery_advice"]["request_id"], "v1")
            self.assertFalse(busy_v_pending["recovery_advice"]["may_resubmit"])
            self.assertEqual(busy_v_pending["recovery_advice"]["poll_tool"], "narwhal.capture_view_result")
            self.assertEqual(harness.op_calls, 1)
            self.assertFalse(capture_mock.called)

            # Genuinely absent visual ID while busy -> retry_after_idle, zero effects.
            busy_v_absent = reader.read("narwhal.capture_view", {"request_id": "v_absent"})
            self.assertEqual(busy_v_absent["status"], "busy")
            self.assertEqual(busy_v_absent["recovery_advice"]["action"], "retry_after_idle")
            self.assertTrue(busy_v_absent["recovery_advice"]["may_resubmit"])
            self.assertEqual(harness.op_calls, 1)
            with self.assertRaises(automation_tools.ReadError):
                reader.read("narwhal.capture_view_result", {"request_id": "v_absent"})

            # Consumed v1 while unrelated UI slot (review_batch) is busy -> poll_original.
            self.assertTrue(harness.decide(True))
            harness.module._ai.pop("visual_pending", None)
            reader._visual_pending = None
            harness.timers.unregister(harness.finish_capture)
            reader._workflow._exchange(
                dict(op="consume_external_visual", binding=binding, request_id="v1", current=ctx)
            )
            harness.module._ai["review_batch"] = {"active": True}
            busy_v_consumed = reader.read("narwhal.capture_view", {"request_id": "v1"})
            self.assertEqual(busy_v_consumed["status"], "busy")
            self.assertEqual(busy_v_consumed["recovery_advice"]["action"], "poll_original")
            self.assertEqual(busy_v_consumed["recovery_advice"]["reason"], "consumed_publication_unknown")
            self.assertFalse(busy_v_consumed["recovery_advice"]["may_resubmit"])
            self.assertEqual(harness.op_calls, 1)
            self.assertFalse(capture_mock.called)

            # Completed v1 while unrelated UI slot is busy -> done, zero extra captures.
            reader._workflow._exchange(
                dict(op="finish_external_visual", binding=binding, request_id="v1", current=ctx, output=dict(VALID_IMAGE))
            )
            busy_v_done = reader.read("narwhal.capture_view", {"request_id": "v1"})
            self.assertEqual(busy_v_done["status"], "busy")
            self.assertEqual(busy_v_done["recovery_advice"]["action"], "done")
            self.assertFalse(busy_v_done["recovery_advice"]["may_resubmit"])
            self.assertEqual(harness.op_calls, 1)
            self.assertFalse(capture_mock.called)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path)
    args, remaining = parser.parse_known_args()
    LIBRARY = args.library.resolve() if args.library else None
    unittest.main(argv=[sys.argv[0], *remaining], verbosity=2)
