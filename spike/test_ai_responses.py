#!/usr/bin/env python3
"""Native-backed Responses contracts; no builds, GUI, external HTTP or paid calls.

Run only after the parent builds the native library, using --library and optionally
--test. Python owns only fixture/orchestration code; parsing and policy exercise
Rust through the existing WorkflowSession ABI. Fixtures use literal official wire
shapes, not the adapter's serializer. Main/UI lifetime tests remain separate.
"""
import argparse
from contextlib import contextmanager
from dataclasses import replace
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib
import json
from pathlib import Path
import queue
import sys
import threading
import time
import unittest
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, build_opener

sys.dont_write_bytecode = True
import test_ai_workflow as workflow

ai, transport = workflow.ai, workflow.http
PROVIDER = "openai_responses"
DOC = "document-A"
KEY = "responses-fixture-key-not-a-real-credential"


def message(text="A literal answer.", ident="msg_1", phase="final_answer"):
    return {"id": ident, "type": "message", "role": "assistant",
            "status": "completed", "phase": phase,
            "content": [{"type": "output_text", "text": text, "annotations": []}]}


def function(call_id="call_1", item_id="fc_item", name="narwhal_document_summary",
             arguments="{}"):
    return {"type": "function_call", "id": item_id, "call_id": call_id,
            "name": name, "arguments": arguments, "status": "completed"}


def reasoning(opaque="opaque-test-state", ident="rs_1"):
    return {"id": ident, "type": "reasoning", "summary": [],
            "encrypted_content": opaque}


def response(*items):
    return {"id": "resp_1", "object": "response", "status": "completed",
            "output": list(items), "usage": {"output_tokens": 5}}


def digest(value):
    # Hash comparisons preserve exact JSON values without dumping opaque state.
    raw = json.dumps(value, ensure_ascii=False, sort_keys=True,
                     separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *_args, **_kwargs):
        return None


@contextmanager
def local_http(replies, *, hold=False, status=200):
    """Bounded real HTTP; no proxies/redirects or non-loopback socket targets.

    Authentication is recorded as a boolean, never as a header dump. Events hold
    headers until a lifecycle transition has happened, without timing races.
    """
    seen, errors = [], []
    arrived, release = threading.Event(), threading.Event()
    if not hold:
        release.set()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            try:
                length = int(self.headers["Content-Length"])
                if not 0 < length <= 262144:
                    raise ValueError("request bound")
                body = json.loads(self.rfile.read(length))
                index = len(seen)
                seen.append({"path": self.path, "body": body,
                             "bearer_ok": self.headers.get("Authorization") == "Bearer " + KEY,
                             "content_type": self.headers.get("Content-Type")})
                arrived.set()
                if not release.wait(5):
                    raise TimeoutError("fixture release")
                raw = json.dumps(replies[index], ensure_ascii=False).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
            except (BrokenPipeError, ConnectionResetError):
                # A logically cancelled client may close after headers arrive.
                pass
            except Exception as exc:
                errors.append(type(exc).__name__)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever,
                              kwargs={"poll_interval": .01}, daemon=True)
    thread.start()
    endpoint = f"http://127.0.0.1:{server.server_port}/v1"
    opener = build_opener(ProxyHandler({}), NoRedirect())

    def send(prepared):
        def open_local(request, timeout):
            parsed = urlsplit(request.full_url)
            if (parsed.scheme != "http" or parsed.hostname != "127.0.0.1"
                    or parsed.port != server.server_port or parsed.username is not None):
                raise ValueError("fixture forbids non-local HTTP")
            return opener.open(request, timeout=min(timeout, 5))
        return transport.send_turn(prepared, {"TEST_KEY": KEY}, opener=open_local)

    try:
        yield endpoint, seen, errors, arrived, release, send
    finally:
        release.set()
        server.shutdown()
        server.server_close()
        thread.join(2)


class ResponsesTests(unittest.TestCase):
    maxDiff = 400

    def finish(self, session, data, **kwargs):
        prepared = session.prepare(DOC, user_text="Inspect without modifying CAD.", **kwargs)
        return session.finish(workflow.send(prepared, data), DOC)

    def rejected(self, session, state, outcome, code=None):
        self.assertEqual(outcome["status"], "failed")
        if code is not None:
            self.assertEqual(outcome["code"], code)
        self.assertFalse(outcome.get("response", {}).get("tool_calls"))
        self.assertFalse(any(m.role == "assistant" for m in state.messages))
        with self.assertRaises(ai.WorkflowUnavailable):
            session.record_results(outcome["token"], [
                {"call_id": "call_1", "output": {}, "is_error": False}], DOC)

    def assert_hidden(self, needle, text):
        self.assertFalse(needle in text, "private fixture data leaked (payload omitted)")

    def assert_no_tools(self, body):
        tools = body.get("tools", [])
        self.assertTrue(isinstance(tools, list), "tools must be absent or a list")
        self.assertEqual(len(tools), 0, "request must grant no tools")

    def assert_private_body(self, body):
        self.assertIs(body["store"], False)
        self.assertIs(body["background"], False)
        self.assertIs(body["stream"], False)
        self.assertEqual(body["truncation"], "disabled")
        self.assertIn("reasoning.encrypted_content", body["include"])
        keys = tuple(body)
        self.assertNotIn("messages", keys)
        self.assertNotIn("max_tokens", keys)
        self.assertNotIn("previous_response_id", keys)
        self.assertNotIn("conversation", keys)

    def test_real_http_mixed_replay_keeps_order_phase_and_encrypted_state(self):
        raw_reasoning = reasoning()
        raw_reasoning["summary"] = [{"type": "summary_text", "text": "private-summary-canary"}]
        first = response(raw_reasoning, message("Inspecting. ", phase="commentary"),
                         function(arguments="{  }"),
                         message("Need selection.", "msg_2"),
                         function("call_2", "fc_second", "narwhal_selection_summary"))
        with local_http([first, response(message("Finished.", "msg_3"))]) as wire:
            endpoint, seen, errors, _arrived, _release, send = wire
            with workflow.workflow(PROVIDER) as (state, session):
                state.provider = replace(state.provider, endpoint=endpoint)
                prepared = session.prepare(DOC, user_text="Inspect.", max_tokens=128)
                receipt = send(prepared)
                self.assertIsNone(receipt.failure)
                outcome = session.finish(receipt, DOC)
                self.assertEqual(outcome["status"], "tool_calls")
                self.assertEqual(outcome["response"]["text"], "Inspecting. Need selection.")
                self.assertEqual([c["id"] for c in outcome["response"]["tool_calls"]],
                                 ["call_1", "call_2"])
                self.assertNotIn("replay_items", tuple(outcome["response"]))
                for hidden in ("opaque-test-state", "private-summary-canary"):
                    self.assert_hidden(hidden, json.dumps(outcome))
                    self.assert_hidden(hidden, repr(state))
                session.record_results(outcome["token"], [
                    {"call_id": "call_1", "output": {"units": "Millimeters"}, "is_error": False},
                    {"call_id": "call_2", "output": {"code": "selection_unavailable"}, "is_error": True}], DOC)
                following = session.prepare(DOC, continuation=True, max_tokens=128)
                self.assertEqual(session.finish(send(following), DOC)["status"], "completed")
                self.assertEqual(state.messages[-1].text, "Finished.")
                self.assert_hidden(KEY, repr(prepared) + repr(following) + repr(receipt) + repr(state))
            self.assertEqual(len(seen), 2)
            for request in seen:
                self.assertEqual(request["path"], "/v1/responses")
                self.assertTrue(request["bearer_ok"], "environment credential was not used")
                self.assertEqual(request["content_type"], "application/json")
                self.assert_private_body(request["body"])
                self.assertEqual(request["body"]["max_output_tokens"], 128)
            self.assertEqual(seen[0]["body"]["input"], [{"role": "user", "content": "Inspect."}])
            replay = seen[1]["body"]["input"]
            self.assertEqual(len(replay), 8)
            self.assertEqual(digest(replay[1:6]), digest(first["output"]))
            self.assertEqual([item["type"] for item in replay[-2:]],
                             ["function_call_output", "function_call_output"])
            self.assertEqual([item["call_id"] for item in replay[-2:]], ["call_1", "call_2"])
            self.assertEqual(json.loads(replay[-1]["output"]),
                             {"is_error": True, "output": {"code": "selection_unavailable"}})
            self.assertEqual(errors, [])

    def test_explicit_provider_and_model_select_route_not_substrings(self):
        popup = importlib.import_module("narwhal3d.ai_settings_popup")
        saved = []
        draft = popup.PopupModel(ai.set_provider("openai", "gpt-fixture"),
                                 anchor=(600, 500), window_size=(900, 700), scale=1,
                                 on_save=saved.append,
                                 on_refresh=lambda _config: self.fail("unexpected model discovery"))
        draft.activate("provider")
        self.assertIn(("openai_responses", "OpenAI Responses"), draft.choices())
        draft.choose_provider(PROVIDER)
        self.assertTrue(draft.save())
        self.assertEqual(saved[0].provider_id, PROVIDER)
        self.assertEqual(saved[0].model, "gpt-fixture")
        self.assertEqual(saved[0].endpoint, "https://api.openai.com/v1")
        self.assertEqual(saved[0].credential_env, "OPENAI_API_KEY")
        for provider, model, path in (
                (PROVIDER, "ordinary-model-without-api-hints", "/v1/responses"),
                ("openai", "responses-gpt-5-reasoning", "/v1/chat/completions"),
                ("openai_compatible", "responses-o3", "/v1/chat/completions")):
            with self.subTest(provider=provider), local_http([
                    response(message()) if provider == PROVIDER else workflow.payload(provider)]) as wire:
                endpoint, seen, errors, _arrived, _release, send = wire
                with workflow.workflow(provider) as (state, session):
                    state.provider = ai.set_provider(provider, model, endpoint, credential_env="TEST_KEY")
                    prepared = session.prepare(DOC, user_text="Explain.")
                    self.assertEqual(prepared.data["body"]["model"], model)
                    self.assertEqual(session.finish(send(prepared), DOC)["status"], "completed")
                self.assertEqual(seen[0]["path"], path)
                self.assertEqual(errors, [])

    def test_cancellation_and_late_http_are_logical_not_physical(self):
        with local_http([response(function(), message("Late."))], hold=True) as wire:
            endpoint, seen, errors, arrived, release, send = wire
            with workflow.workflow(PROVIDER) as (state, session):
                state.provider = replace(state.provider, endpoint=endpoint)
                prepared = session.prepare(DOC, user_text="Old.")
                receipts = queue.Queue()
                worker = threading.Thread(target=lambda: receipts.put(send(prepared)), daemon=True)
                worker.start()
                try:
                    self.assertTrue(arrived.wait(3), "loopback request did not arrive")
                    cancelled = session.invalidate()
                    self.assertFalse(cancelled["physical_http_cancelled"])
                    self.assertTrue(prepared.cancel_event.is_set())
                    self.assertTrue(worker.is_alive(), "HTTP was not held by fixture")
                finally:
                    release.set()
                    worker.join(6)
                self.assertFalse(worker.is_alive(), "transport did not finish")
                receipt = receipts.get(timeout=1)
                self.assertEqual(receipt.failure, "cancelled")
                self.assertFalse(receipt.physical_http_cancelled)
                self.assertEqual(session.finish(receipt, DOC)["status"], "stale")
                self.assertFalse(any(m.role == "assistant" for m in state.messages))
                cancelled_receipt = transport.send_turn(prepared, {},
                    opener=lambda *_a, **_k: self.fail("cancelled request opened HTTP"))
                self.assertEqual(cancelled_receipt.failure, "cancelled")
            self.assertEqual(len(seen), 1)
            self.assertEqual(errors, [])
        with workflow.workflow(PROVIDER) as (_state, session):
            prepared = session.prepare(DOC, user_text="Timeout.", timeout_ms=1)
            time.sleep(.01)
            self.assertEqual(session.poll_timeout()["status"], "timeout")
            receipt = transport.TurnTransportResult(prepared.data["token"],
                                                    raw=json.dumps(response(function())))
            self.assertEqual(session.finish(receipt, DOC)["status"], "stale")

    def test_new_chat_provider_model_endpoint_and_document_detach_old_receipts(self):
        for change in ("new_chat", "provider", "model", "endpoint", "document"):
            with self.subTest(change=change), workflow.workflow(PROVIDER) as (state, session):
                old = session.prepare(DOC, user_text="Old.")
                receipt = workflow.send(old, response(reasoning(), function(), message("Late.")))
                document = "document-B" if change == "document" else DOC
                if change == "new_chat":
                    state.new_chat()
                    self.assertFalse(state.messages)
                elif change == "provider":
                    state.provider = ai.set_provider("openai", "fixture-model", credential_env="TEST_KEY")
                elif change == "model":
                    state.provider = replace(state.provider, model="different-model")
                elif change == "endpoint":
                    state.provider = replace(state.provider, endpoint="http://127.0.0.1:9999/v1")
                self.assertEqual(session.finish(receipt, document)["status"], "stale")
                self.assertNotIn("Late.", [m.text for m in state.messages])
                fresh = session.prepare(document, user_text="Fresh.")
                body = fresh.data["body"]
                self.assert_hidden("opaque-test-state", json.dumps(body))
                self.assert_hidden("fc_item", json.dumps(body))
                if change == "document":
                    self.assert_no_tools(body)
                    self.assertFalse(fresh.data["binding"]["allow_reads"])
                self.assertEqual(session.finish(receipt, document)["status"], "stale")
                self.assertEqual(state.status, "sending")
                data = (workflow.payload("openai", "Fresh answer.") if change == "provider"
                        else response(message("Fresh answer.")))
                self.assertEqual(session.finish(workflow.send(fresh, data), document)["status"], "completed")
                self.assertEqual(state.messages[-1].text, "Fresh answer.")

    def test_credentials_and_provider_error_bodies_never_enter_repr_or_errors(self):
        data = {"error": {"code": "invalid_api_key", "message": "rejected " + KEY}}
        with local_http([data], status=401) as wire:
            endpoint, seen, errors, _arrived, _release, send = wire
            with workflow.workflow(PROVIDER) as (state, session):
                state.provider = replace(state.provider, endpoint=endpoint)
                prepared = session.prepare(DOC, user_text="Ask.")
                receipt = send(prepared)
                self.assertEqual(receipt.failure, "http_error")
                self.assertEqual(receipt.http_status, 401)
                self.assertIsNone(receipt.raw)
                outcome = session.finish(receipt, DOC)
                self.assertEqual(outcome["status"], "transport_failed")
                self.assert_hidden(KEY, repr(prepared) + repr(receipt) + repr(state) + repr(outcome))
                self.assertFalse(any(m.role == "assistant" for m in state.messages))
            self.assertTrue(seen[0]["bearer_ok"])
            self.assertEqual(errors, [])
        with workflow.workflow(PROVIDER) as (state, session):
            outcome = self.finish(session, dict(response(function()), error=data["error"]))
            self.rejected(session, state, outcome)
            self.assert_hidden(KEY, repr(state) + repr(outcome))
            prepared = session.prepare(DOC, user_text="Missing key.")
            opened = []
            def forbidden_open(*_args, **_kwargs):
                opened.append(True)
                raise RuntimeError("fixture forbids this request")
            receipt = transport.send_turn(prepared, {}, opener=forbidden_open)
            self.assertFalse(opened, "missing credential reached HTTP opener")
            self.assertIsNotNone(receipt.failure)
            self.assert_hidden(KEY, repr(receipt) + repr(prepared))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", required=True, type=Path)
    parser.add_argument("--test", choices=unittest.defaultTestLoader.getTestCaseNames(ResponsesTests))
    args = parser.parse_args()
    workflow.LIBRARY = args.library.resolve()
    suite = (unittest.TestSuite([ResponsesTests(args.test)]) if args.test else
             unittest.defaultTestLoader.loadTestsFromTestCase(ResponsesTests))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    raise SystemExit(not result.wasSuccessful())
