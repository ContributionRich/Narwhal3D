#!/usr/bin/env python3
"""Actual Rust-backed conversation/HTTP-adapter tests; deterministic local fixtures."""
import argparse
from contextlib import contextmanager
import importlib
import json
from pathlib import Path
import sys
import threading
import time
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
ai = importlib.import_module("narwhal3d.ai_assistant")
http = importlib.import_module("narwhal3d.ai_transport")
LIBRARY = None


def payload(provider, text="answer", calls=(), reason=None):
    if provider == "anthropic":
        blocks = ([{"type": "text", "text": text}] if text else [])
        blocks += [{"type": "tool_use", "id": ident, "name": name, "input": args}
                   for ident, name, args in calls]
        return {"role": "assistant", "content": blocks,
                "stop_reason": reason or ("tool_use" if calls else "end_turn"),
                "usage": {"output_tokens": 5}}
    message = {"role": "assistant", "content": text or None}
    if calls:
        message["tool_calls"] = [{"id": ident, "type": "function", "function": {
            "name": name, "arguments": json.dumps(args)}} for ident, name, args in calls]
    return {"choices": [{"message": message, "finish_reason": reason or ("tool_calls" if calls else "stop")}],
            "usage": {"completion_tokens": 5}}


class Response:
    def __init__(self, raw):
        self.raw, self.closed = raw, False
    def read(self, limit):
        return self.raw[:limit]
    def close(self):
        self.closed = True


def send(prepared, data):
    response = Response(json.dumps(data).encode())
    receipt = http.send_turn(prepared, {"TEST_KEY": "private-canary"},
                             opener=lambda _request, timeout: response)
    assert response.closed
    return receipt


@contextmanager
def workflow(provider="openai_compatible", allow=True):
    state = ai.AssistantState(provider=ai.set_provider(provider, "fixture-model", credential_env="TEST_KEY"))
    with ai.WorkflowSession(state, "document-A", allow_reads=allow, library_path=LIBRARY) as session:
        yield state, session


class WorkflowTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform=='linux','qualified dlopen replacement recovery is Linux-only')
    def test_atomic_backend_update_loads_new_inode_without_unloading_old_handle(self):
        import ctypes
        import os
        import shutil
        import subprocess
        import tempfile
        with tempfile.TemporaryDirectory(prefix='native-update-qualification-') as folder:
            folder=Path(folder)
            fixture=folder/'old.rs'
            fixture.write_text('#[unsafe(no_mangle)] pub extern "C" fn narwhal_workflow_abi()->u32{1}\n'
                               '#[unsafe(no_mangle)] pub extern "C" fn narwhal_workflow_api_revision()->u32{9}\n')
            installed=folder/'libnarwhal_automation.so'
            subprocess.run(['rustc','--crate-type','cdylib','--edition','2024',str(fixture),'-o',str(installed)],check=True,capture_output=True)
            old=ctypes.CDLL(str(installed))
            self.assertEqual(old.narwhal_workflow_api_revision(),9)
            with self.assertRaises(ai.WorkflowUnavailable):
                ai._load_workflow_library(installed)  # old on disk must remain refused
            candidate=folder/'candidate.so'
            shutil.copyfile(LIBRARY,candidate)
            os.replace(candidate,installed)
            self.assertEqual(ctypes.CDLL(str(installed)).narwhal_workflow_api_revision(),9,
                             'reproduce the OS loader pathname cache before testing recovery')
            failure=None
            try:
                refreshed=ai._load_workflow_library(installed)
            except ai.WorkflowUnavailable as exc:
                failure=str(exc)
            self.assertIsNone(failure,'updated library on disk must be usable without unsafe dlclose or process restart')
            self.assertEqual(refreshed.narwhal_workflow_api_revision(),12)
            self.assertEqual(old.narwhal_workflow_api_revision(),9,'old native handles remain mapped and callable')
            self.assertIs(ai._load_workflow_library(installed),refreshed,'same installed inode reuses bounded refreshed handle')
            with ai.WorkflowSession(ai.AssistantState(provider=ai.set_provider('openai_compatible','fixture',credential_env='TEST_KEY')),
                                   'new-document',allow_reads=True,library_path=installed) as session:
                request=session.prepare('new-document',user_text='Inspect')
                self.assertIn('narwhal_export',[t['function']['name'] for t in request.data['body']['tools']])

    @unittest.skipUnless(sys.platform == "linux", "real shared-library fixture is Linux-only")
    def test_revision_12_is_atomic_for_assistant_and_transport_callers(self):
        # ctypes consumer admission cannot be qualified by a Rust-only test.
        import ctypes
        import subprocess
        import tempfile
        library = ctypes.CDLL(str(LIBRARY))
        self.assertEqual(library.narwhal_workflow_abi(), 1)
        self.assertEqual(library.narwhal_workflow_api_revision(), 12)
        self.assertEqual(http._native_workflow_rpc(library, 0, {
            "op": "compact_tool_discovery"})["tool_count"], 30)
        with tempfile.TemporaryDirectory(prefix="workflow-revision-contract-") as folder:
            for revision in (None, 0, 11, 13):
                with self.subTest(revision=revision):
                    source = Path(folder) / f"revision-{revision}.rs"
                    source.write_text(
                        '#[unsafe(no_mangle)] pub extern "C" fn narwhal_workflow_abi()->u32{1}\n'
                        + ('' if revision is None else
                           '#[unsafe(no_mangle)] pub extern "C" fn narwhal_workflow_api_revision()->u32{'
                           + str(revision) + '}\n'))
                    fixture = source.with_suffix(".so")
                    subprocess.run(["rustc", "--crate-type", "cdylib", "--edition", "2024",
                                    str(source), "-o", str(fixture)], check=True,
                                   capture_output=True, timeout=30)
                    old = ctypes.CDLL(str(fixture))
                    with self.assertRaisesRegex(ai.WorkflowUnavailable, "native_modeling_update_required"):
                        ai._load_workflow_library(fixture)
                    with self.assertRaisesRegex(http.TransportError, "native_modeling_update_required"):
                        http._native_workflow_rpc(old, 0, {"op": "compact_tool_discovery"})

    def test_parameter_routes_resolve_data_without_publication_or_authority(self):
        # Actual Python/ctypes route and workspace-unit glue; resolver logic is tested in Rust.
        template = dict(template_id="sdk-cylinder", label="SDK cylinder", units="Millimeters",
                        slots=[dict(name="radius", prompt="Radius?", spec=dict(kind="radius", min=1, max=10))],
                        bindings=[dict(step_id="body", field="radius", slot="radius")], constraints=[],
                        steps=[dict(id="body", name="Body", publish=True, replace=None,
                                    action=dict(op="cylinder", center=[0, 0, 0], height=5))])
        answers = dict(template_id="sdk-cylinder", template_revision=1, units="Millimeters", answers=dict(radius=2))
        reader = types.SimpleNamespace(read=lambda tool, arguments: {"unit_system": "Millimeters"})
        def assert_data_only(result, resolved):
            self.assertEqual(result["resolved"], resolved)
            for key in ("authority_carried", "approval_carried", "published"):
                self.assertIs(result[key], False)
            self.assertEqual(result["undo_steps"], 0)
            self.assertNotIn("ticket", result)
        with workflow() as (_state, session):
            for tool, arguments, resolved in (("narwhal_parameter_template", template, False),
                                               ("narwhal_parameter_answers", answers, True)):
                prepared = session.prepare("document-A", user_text="Clarify cylinder")
                reply = send(prepared, payload("openai_compatible", text="", calls=[("parameter-" + tool, tool, arguments)]))
                accepted = session.finish(reply, "document-A")
                self.assertEqual(accepted["status"], "tool_calls")
                result = session.read_tool_result(accepted["token"], "parameter-" + tool, reader, "document-A")
                self.assertFalse(result["is_error"])
                assert_data_only(result["output"], resolved)
                if resolved:
                    self.assertEqual(result["output"]["batch"]["steps"][0]["action"]["radius"], 2)
                session.record_results(accepted["token"], [result], "document-A")
            binding = session._binding("document-A")
            for op, key, arguments, resolved in (("external_parameter_template", "template", template, True),
                                                   ("external_parameter_answers", "answers", dict(answers, template_revision=2), True)):
                result = session._exchange(dict(op=op, binding=binding, request_id=op,
                                                document_units="Millimeters", **{key: arguments}))
                assert_data_only(result, resolved)

    def test_text_preserves_provider_apis_and_secret_boundaries(self):
        for provider in ("openai", "openai_compatible", "anthropic"):
            with self.subTest(provider=provider), workflow(provider) as (state, session):
                prepared = session.prepare("document-A", user_text="inspect")
                receipt = send(prepared, payload(provider))
                result = session.finish(receipt, "document-A")
                self.assertEqual(result["status"], "completed")
                self.assertEqual(state.messages[-1].text, "answer")
                self.assertNotIn("private-canary", repr(receipt) + repr(prepared) + repr(state))
                self.assertFalse(receipt.physical_http_cancelled)

    def test_tool_only_multiple_calls_and_result_round_trip(self):
        for provider in ("openai_compatible", "anthropic"):
            with self.subTest(provider=provider), workflow(provider) as (state, session):
                prepared = session.prepare("document-A", user_text="inspect")
                calls = [("one", "narwhal_document_summary", {}), ("two", "narwhal_selection_summary", {})]
                outcome = session.finish(send(prepared, payload(provider, "", calls)), "document-A")
                self.assertEqual(outcome["status"], "tool_calls")
                self.assertEqual(len(outcome["response"]["tool_calls"]), 2)
                with self.assertRaises(ai.WorkflowUnavailable):
                    session.prepare("document-A", continuation=True)
                results = [{"call_id": "one", "output": {"units": "Millimeters"}, "is_error": False},
                           {"call_id": "two", "output": {"code": "selection_unavailable"}, "is_error": True}]
                with self.assertRaises(ai.WorkflowUnavailable):
                    session.record_results(outcome["token"], list(reversed(results)), "document-A")
                session.record_results(outcome["token"], results, "document-A")
                prepared2 = session.prepare("document-A", continuation=True)
                messages = prepared2.data["body"]["messages"]
                if provider == "anthropic":
                    blocks = messages[-1]["content"]
                    self.assertEqual([b["tool_use_id"] for b in blocks], ["one", "two"])
                    self.assertTrue(blocks[1]["is_error"])
                else:
                    self.assertEqual([m["tool_call_id"] for m in messages[-2:]], ["one", "two"])
                    self.assertTrue(json.loads(messages[-1]["content"])["is_error"])
                self.assertEqual(session.finish(send(prepared2, payload(provider)), "document-A")["status"], "completed")

    def test_new_chat_cannot_receive_old_answer_or_call(self):
        for calls in ([], [("one", "narwhal_document_summary", {})]):
            with self.subTest(tool_only=bool(calls)), workflow() as (state, session):
                old = session.prepare("document-A", user_text="old chat")
                receipt = send(old, payload("openai_compatible", "late", calls))
                state.new_chat()
                self.assertEqual(session.finish(receipt, "document-A")["status"], "stale")
                self.assertFalse(state.messages)
                fresh = session.prepare("document-A", user_text="new chat")
                self.assertEqual(session.finish(receipt, "document-A")["status"], "stale")
                self.assertEqual([m.text for m in state.messages], ["new chat"])
                self.assertEqual(state.status, "sending")
                self.assertEqual(session.finish(send(fresh, payload("openai_compatible", "fresh")), "document-A")["status"], "completed")
                self.assertEqual(state.messages[-1].text, "fresh")

    def test_changed_config_or_document_invalidates_old_response(self):
        for kind in ("provider", "model", "endpoint", "document"):
            with self.subTest(kind=kind), workflow() as (state, session):
                old = session.prepare("document-A", user_text="old")
                receipt = send(old, payload("openai_compatible", "late"))
                doc = "document-B" if kind == "document" else "document-A"
                if kind == "model": state.provider = ai.set_provider("openai_compatible", "changed", credential_env="TEST_KEY")
                if kind == "provider": state.provider = ai.set_provider("openai", "fixture-model", credential_env="TEST_KEY")
                if kind == "endpoint": state.provider = ai.set_provider("openai_compatible", "fixture-model", endpoint="http://localhost:9999/v1", credential_env="TEST_KEY")
                self.assertEqual(session.finish(receipt, doc)["status"], "stale")
                self.assertNotIn("late", [m.text for m in state.messages])

    def test_cancel_timeout_and_replay_have_explicit_outcomes(self):
        with workflow() as (state, session):
            old = session.prepare("document-A", user_text="old")
            cancelled = session.invalidate()
            self.assertFalse(cancelled["physical_http_cancelled"])
            receipt = http.send_turn(old, {}, opener=lambda *a, **k: self.fail("cancelled request sent"))
            self.assertEqual(receipt.failure, "cancelled")
            self.assertEqual(session.finish(receipt, "document-A")["status"], "stale")
            prepared = session.prepare("document-A", user_text="timeout", timeout_ms=1)
            # Isolate the native expiry gate from HTTP preflight timing.
            receipt = http.TurnTransportResult(prepared.data["token"], raw=json.dumps(payload("openai_compatible")))
            time.sleep(.01)
            self.assertEqual(session.finish(receipt, "document-A")["status"], "timeout")
            self.assertEqual(session.finish(receipt, "document-A")["status"], "stale")

    def test_no_read_consent_or_selection_toggle_means_no_tools(self):
        for allow in (False, True):
            with self.subTest(allow=allow), workflow(allow=allow) as (state, session):
                state.include_selection = False
                prepared = session.prepare("document-A", user_text="ask", context={"private": "selection-canary"})
                self.assertNotIn("tools", prepared.data["body"])
                self.assertNotIn("selection-canary", json.dumps(prepared.data["body"]))
                calls = [("one", "narwhal_document_summary", {})]
                result = session.finish(send(prepared, payload("openai_compatible", "", calls)), "document-A")
                self.assertEqual(result["code"], "tools_not_authorized")

    def test_budgets_truncation_malformed_and_unsupported_calls(self):
        with workflow() as (_state, session):
            for kwargs in ({"context": "x" * 32769}, {"max_tokens": 8193}, {"user_text": "x" * 8001}):
                with self.assertRaises(ai.WorkflowUnavailable):
                    session.prepare("document-A", **({"user_text": "ask"} | kwargs))
        for data, code in ((payload("openai_compatible", "partial", reason="length"), "truncated_response"),
                           (payload("anthropic", "partial", reason="max_tokens"), "truncated_response"),
                           (payload("openai_compatible", "", [("x", "shell", {})]), "unsupported_tool"),
                           (payload("openai_compatible", "", [("x", "narwhal_document_summary", {"execute": True})]), "invalid_tool_arguments")):
            provider = "anthropic" if "stop_reason" in data else "openai_compatible"
            with self.subTest(code=code), workflow(provider) as (_state, session):
                p = session.prepare("document-A", user_text="ask")
                result = session.finish(send(p, data), "document-A")
                self.assertEqual(result["status"], "failed")
                self.assertEqual(result["code"], code)

    def test_unknown_json_arguments_and_output_tokens_are_refused(self):
        with workflow() as (_state, session):
            p = session.prepare("document-A", user_text="ask", max_tokens=10)
            data = payload("openai_compatible")
            data["usage"]["completion_tokens"] = 11
            self.assertEqual(session.finish(send(p, data), "document-A")["code"], "output_token_limit")
        with workflow() as (_state, session):
            p = session.prepare("document-A", user_text="ask")
            data = payload("openai_compatible", "", [("x", "narwhal_object_summary", {})])
            data["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] = '{"object_id":"a","object_id":"b"}'
            self.assertEqual(session.finish(send(p, data), "document-A")["status"], "failed")

    def test_prose_is_not_a_tool_and_main_thread_is_enforced(self):
        with workflow() as (state, session):
            p = session.prepare("document-A", user_text="ask")
            prose = '```json\n{"command":"Delete"}\n```'
            receipt = send(p, payload("openai_compatible", prose))
            seen = []
            def wrong_thread():
                try: session.finish(receipt, "document-A")
                except ai.WorkflowUnavailable: seen.append("refused")
            worker = threading.Thread(target=wrong_thread)
            worker.start(); worker.join(timeout=1)
            self.assertEqual(seen, ["refused"])
            result = session.finish(receipt, "document-A")
            self.assertFalse(result["response"]["tool_calls"])
            self.assertEqual(state.messages[-1].text, prose)

    def test_turn_action_and_total_token_budgets(self):
        with workflow() as (_state, session):
            for _ in range(24):
                p = session.prepare("document-A", user_text="ask")
                self.assertEqual(session.finish(send(p, payload("openai_compatible")), "document-A")["status"], "completed")
            with self.assertRaisesRegex(ai.WorkflowUnavailable, "turn_budget"):
                session.prepare("document-A", user_text="ninth")
        with workflow() as (_state, session):
            for turn in range(9):
                p = session.prepare("document-A", user_text="ask")
                data = payload("openai_compatible")
                data["usage"]["completion_tokens"] = 4096
                result = session.finish(send(p, data), "document-A")
                self.assertEqual(result["status"], "completed" if turn < 8 else "failed")
            self.assertEqual(result["code"], "token_budget")
        with workflow() as (_state, session):
            for turn in range(17):
                p = session.prepare("document-A", user_text="ask")
                calls = [(f"{turn}-{i}", "narwhal_document_summary", {}) for i in range(4)]
                outcome = session.finish(send(p, payload("openai_compatible", "", calls)), "document-A")
                if turn == 16:
                    self.assertEqual(outcome["code"], "action_budget")
                else:
                    session.record_results(outcome["token"], [{"call_id": c[0], "output": {}, "is_error": False} for c in calls], "document-A")

    def test_completed_tool_call_id_cannot_be_replayed(self):
        with workflow() as (_state, session):
            calls = [("repeat", "narwhal_document_summary", {})]
            p = session.prepare("document-A", user_text="ask")
            outcome = session.finish(send(p, payload("openai_compatible", "", calls)), "document-A")
            session.record_results(outcome["token"], [{"call_id": "repeat", "output": {}, "is_error": False}], "document-A")
            p = session.prepare("document-A", continuation=True)
            self.assertEqual(session.finish(send(p, payload("openai_compatible", "", calls)), "document-A")["code"], "replayed_tool_call")

    def test_old_tool_callbacks_do_not_reset_new_pending_context(self):
        for callback in ("results", "resolve"):
            with self.subTest(callback=callback), workflow() as (_state, session):
                old = session.prepare("document-A", user_text="old")
                outcome = session.finish(send(old, payload("openai_compatible", "", [("old-call", "narwhal_document_summary", {})])), "document-A")
                fresh = session.prepare("document-B", user_text="new")
                with self.assertRaises(ai.WorkflowUnavailable):
                    if callback == "results":
                        session.record_results(outcome["token"], [{"call_id": "old-call", "output": {}, "is_error": False}], "document-A")
                    else:
                        session.read_tool_result(outcome["token"], "old-call", None, "document-A")
                result = session.finish(send(fresh, payload("openai_compatible", "fresh")), "document-B")
                self.assertEqual(result["status"], "completed")

    def test_unicode_envelope_and_oversized_completion_retire_request(self):
        with workflow() as (_state, session):
            p = session.prepare("document-A", user_text="ask")
            data = payload("openai_compatible")
            data["opaque_metadata"] = "é" * 180000
            receipt = http.TurnTransportResult(p.data["token"], raw=json.dumps(data, ensure_ascii=False))
            self.assertEqual(session.finish(receipt, "document-A")["status"], "completed")
            p = session.prepare("document-A", user_text="ask")
            oversized = http.TurnTransportResult(p.data["token"], raw="x" * 1048576)
            self.assertNotEqual(session.finish(oversized, "document-A")["status"], "completed")
            self.assertEqual(session.prepare("document-A", user_text="retry").data["status"], "ready")

    def test_poll_expires_logical_request_without_waiting_for_http(self):
        with workflow() as (state, session):
            prepared = session.prepare("document-A", user_text="ask", timeout_ms=1)
            time.sleep(.01)
            outcome = session.poll_timeout()
            self.assertEqual(outcome["status"], "timeout")
            self.assertFalse(outcome["physical_http_cancelled"])
            self.assertTrue(prepared.cancel_event.is_set())
            self.assertEqual(state.error, "timeout")
            receipt = http.TurnTransportResult(prepared.data["token"], raw=json.dumps(payload("openai_compatible")))
            self.assertEqual(session.finish(receipt, "document-A")["status"], "stale")

    def test_document_change_does_not_transfer_read_grant(self):
        with workflow() as (_state, session):
            prepared = session.prepare("document-B", user_text="new document")
            self.assertFalse(prepared.data["binding"]["allow_reads"])
            self.assertNotIn("tools", prepared.data["body"])
            receipt = http.TurnTransportResult(prepared.data["token"], raw=json.dumps(payload("openai_compatible")))
            with self.assertRaisesRegex(ai.WorkflowUnavailable, "document_context_identity_required"):
                session.finish(receipt, None)

    def test_missing_backend_is_explicit_not_text_fallback(self):
        with workflow() as (_state, session):
            with self.assertRaisesRegex(ai.WorkflowUnavailable, "document_context_identity_required"):
                session.prepare(None, user_text="inspect")
        state = ai.AssistantState(provider=ai.set_provider("openai_compatible", "fixture"))
        with self.assertRaises(ai.WorkflowUnavailable):
            ai.WorkflowSession(state, "document-A", library_path="/nonexistent/narwhal-workflow.so")
        self.assertEqual(ai.build_request(state)["model"], "fixture")

    def test_reconcile_resume_1025_object_table_and_failed_detail_read_remain_unverifiable(self):
        ai_modeling = importlib.import_module("narwhal3d.ai_modeling")
        target_1025 = "00000000-0000-0000-0000-000000001025"
        known_existing = "00000000-0000-0000-0000-000000000001"
        deleted_id = "00000000-0000-0000-0000-00000000dead"
        unreadable_exists_id = "00000000-0000-0000-0000-00000000bad1"

        class FakeBrokenGeometry:
            @property
            def IsValid(self):
                raise RuntimeError("detail_inspection_failed")

        class FakeObjectTable:
            def __init__(self, items, *, failing_find_ids=()):
                self._items = list(items)
                self._by_id = {str(obj.Attributes.Id).lower(): obj for obj in self._items}
                self._failing = {oid.lower() for oid in failing_find_ids}

            def __iter__(self):
                return iter(self._items)

            def __len__(self):
                return len(self._items)

            def FindId(self, oid):
                key = str(oid).lower()
                if key in self._failing:
                    raise RuntimeError("find_id_failed")
                return self._by_id.get(key)

        def make_fake_obj(oid):
            return types.SimpleNamespace(
                Attributes=types.SimpleNamespace(
                    Id=oid,
                    Name="Part",
                    LayerIndex=0,
                    ObjectColor=(0, 0, 0, 255),
                    ColorSource="Layer",
                    Visible=True,
                ),
                Geometry=FakeBrokenGeometry(),
            )

        filler = [
            make_fake_obj(known_existing),
            *[make_fake_obj(f"11111111-1111-4111-8111-{i:012x}") for i in range(2, 1025)],
            make_fake_obj(target_1025),
        ]
        self.assertEqual(len(filler), 1025)

        layer = types.SimpleNamespace(
            Id="00000000-0000-0000-0000-000000000001",
            ParentLayerId="00000000-0000-0000-0000-000000000000",
            Visible=True,
            Locked=False,
        )
        fake_file = types.SimpleNamespace(
            Objects=FakeObjectTable(filler, failing_find_ids=(unreadable_exists_id,)),
            Layers=[layer],
            Encode=lambda: "fake-encoded-document-v2",
        )
        fake_app = types.SimpleNamespace(
            model=types.SimpleNamespace(
                file=fake_file,
                current_layer_index=0,
                unit_system=lambda: "Millimeters",
                absolute_tolerance=lambda: 0.001,
            ),
            active_command=None,
            ctx=types.SimpleNamespace(
                undo=types.SimpleNamespace(enabled=True, current_serial=0, top_serial=5),
            ),
        )

        capsule_obj = {
            "schema": "narwhal.ai.resume_capsule.v1",
            "version": 1,
            "document": {
                "document_context": "document-A",
                "document_fingerprint": "a" * 64,
                "units": "Millimeters",
                "undo_top_serial": 4,
            },
            "user_intent": ["Check 1025-object reconciliation"],
            "omitted_intents": 0,
            "committed_objects": [
                {"object_id": target_1025, "call_id": "c1", "step_id": "s1", "operation": "narwhal_model", "undo_serial": 4},
                {"object_id": known_existing, "call_id": "c2", "step_id": "s2", "operation": "narwhal_model", "undo_serial": 4},
                {"object_id": unreadable_exists_id, "call_id": "c3", "step_id": "s3", "operation": "narwhal_model", "undo_serial": 4},
                {"object_id": deleted_id, "call_id": "c4", "step_id": "s4", "operation": "narwhal_model", "undo_serial": 4},
            ],
            "receipts": [],
            "unresolved_work": [],
            "spent_call_ids": ["c1", "c2", "c3", "c4"],
            "authority_carried": False,
            "requires_current_reads": True,
            "requires_fresh_authority": True,
        }
        capsule_json = json.dumps(capsule_obj)

        with workflow() as (_state, session):
            result = ai_modeling.reconcile_resume(fake_app, session, "document-A", capsule_json)
            self.assertEqual(result["status"], "resume_reconciliation_report")
            self.assertFalse(result["resumed"])
            self.assertFalse(result["authority_carried"])
            self.assertFalse(result["live_tickets_granted"])
            self.assertFalse(result["build_authority_granted"])
            self.assertFalse(result["image_consent_granted"])
            self.assertFalse(result["export_consent_granted"])
            self.assertFalse(result["edits_replayed"])

            report = result["report"]
            self.assertEqual(report["summary"]["missing"], 1)
            self.assertEqual(report["summary"]["unverifiable"], 3)
            by_id = {entry["object_id"]: entry for entry in report["objects"]}

            # Target at position 1025 whose detail inspection failed MUST remain Unverifiable.
            self.assertEqual(by_id[target_1025]["category"], "unverifiable")
            self.assertIs(by_id[target_1025]["present_in_document"], True)
            self.assertFalse(by_id[target_1025]["read_completed"])
            self.assertEqual(by_id[target_1025]["reason"], "inspection_failed")

            # Known-existing object at position 1 whose detail inspection failed MUST remain Unverifiable.
            self.assertEqual(by_id[known_existing]["category"], "unverifiable")
            self.assertIs(by_id[known_existing]["present_in_document"], True)
            self.assertFalse(by_id[known_existing]["read_completed"])
            self.assertEqual(by_id[known_existing]["reason"], "inspection_failed")

            # Failed existence check MUST remain Unverifiable.
            self.assertEqual(by_id[unreadable_exists_id]["category"], "unverifiable")
            self.assertIsNone(by_id[unreadable_exists_id]["present_in_document"])
            self.assertFalse(by_id[unreadable_exists_id]["read_completed"])
            self.assertEqual(by_id[unreadable_exists_id]["reason"], "existence_read_failed")

            # Genuinely deleted control MUST classify as Missing.
            self.assertEqual(by_id[deleted_id]["category"], "missing")
            self.assertIs(by_id[deleted_id]["present_in_document"], False)
            self.assertTrue(by_id[deleted_id]["read_completed"])
            self.assertEqual(by_id[deleted_id]["reason"], "object_not_found")

            # Cross-document reconciliation refuses both on foreign session and foreign capsule.
            with self.assertRaisesRegex(ai.WorkflowUnavailable, "resume_reads_not_authorized"):
                ai_modeling.reconcile_resume(fake_app, session, "document-B", capsule_json)
        with ai.WorkflowSession(
            ai.AssistantState(provider=ai.set_provider("openai_compatible", "fixture-model", credential_env="TEST_KEY")),
            "document-B",
            allow_reads=True,
            library_path=LIBRARY,
        ) as foreign_session:
            with self.assertRaisesRegex(ai.WorkflowUnavailable, "resume_document_context_mismatch"):
                ai_modeling.reconcile_resume(fake_app, foreign_session, "document-B", capsule_json)

    def test_opted_in_draft_consumer_rejects_aba_without_receipt_or_authority_effects(self):
        # Python is required to drive the real ModelingReader ctypes consumer.
        from unittest.mock import patch
        ai_modeling = importlib.import_module("narwhal3d.ai_modeling")
        original_init = ai.WorkflowSession.__init__

        def init_with_library(session, state, document, *, allow_reads=False, library_path=None):
            original_init(session, state, document, allow_reads=allow_reads,
                          library_path=LIBRARY if library_path is None else library_path)

        with patch.object(ai.WorkflowSession, "__init__", init_with_library):
            reader = ai_modeling.ModelingReader(types.SimpleNamespace(model=types.SimpleNamespace(file=None)), "sdk-fixture",
                                               "document-A", lambda: None)
        self.addCleanup(reader.close)
        timeline = reader.read("narwhal.receipt_timeline", {})
        batch = {"label": "Owned draft", "steps": [{
            "id": "box", "name": "Box", "publish": True,
            "action": {"op": "box", "origin": [0, 0, 0], "size": [1, 2, 3]}}]}
        first = reader.read("narwhal.draft", {"request_id": "sdk_create", "draft": {
            "op": "create", "draft_id": "sdk_draft", "batch": batch}})
        self.assertFalse(first["applied"])
        self.assertFalse(first["staged"])
        self.assertFalse(first["authority_carried"])
        reader.read("narwhal.draft", {"request_id": "sdk_discard", "draft": {
            "op": "discard", "draft_id": "sdk_draft"}})
        second = reader.read("narwhal.draft", {"request_id": "sdk_recreate", "draft": {
            "op": "create", "draft_id": "sdk_draft", "batch": batch}})
        self.assertGreater(second["revision"], first["revision"])
        stale = reader.read("narwhal.draft", {"request_id": "sdk_stale", "draft": {
            "op": "get", "draft_id": "sdk_draft", "expected_revision": first["revision"]}})
        self.assertEqual(stale["status"], "refused")
        self.assertEqual(stale["code"], "stale_draft")
        self.assertFalse(stale["applied"])
        self.assertEqual(reader.read("narwhal.receipt_timeline", {}), timeline)

    def test_native_subset_prepare_cannot_accept_unnegotiated_model_or_enable_reads(self):
        # Exercise Python transport of the pin through the real compiled backend.
        with workflow() as (_state, session):
            before = session._exchange({"op": "receipt_timeline"})
            prepared = session.prepare("document-A", user_text="Inspect only",
                                       tool_subset=["narwhal_inspect"])
            self.assertEqual([tool["function"]["name"] for tool in prepared.data["body"]["tools"]],
                             ["narwhal_inspect"])
            batch = {"label": "Not negotiated", "steps": [{
                "id": "box", "name": "Box", "publish": True,
                "action": {"op": "box", "origin": [0, 0, 0], "size": [1, 2, 3]}}]}
            outcome = session.finish(send(prepared, payload("openai_compatible", "", [
                ("unnegotiated", "narwhal_model", batch)])),
                "document-A")
            self.assertEqual(outcome["status"], "failed")
            self.assertEqual(outcome["code"], "tool_not_negotiated")
            self.assertEqual(session._exchange({"op": "receipt_timeline"}), before)
        with workflow(allow=False) as (_state, session):
            with self.assertRaisesRegex(ai.WorkflowUnavailable, "tools_not_authorized"):
                session.prepare("document-A", user_text="No grant",
                                tool_subset=["narwhal_inspect"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", required=True, type=Path)
    parser.add_argument("--test", choices=unittest.defaultTestLoader.getTestCaseNames(WorkflowTests))
    args = parser.parse_args()
    LIBRARY = args.library.resolve()
    suite = unittest.TestSuite([WorkflowTests(args.test)]) if args.test else unittest.defaultTestLoader.loadTestsFromTestCase(WorkflowTests)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    raise SystemExit(not result.wasSuccessful())
