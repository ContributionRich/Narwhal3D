#!/usr/bin/env python3
"""Deterministic local-socket tests and mutations for native HTTP physical cancellation."""
from __future__ import annotations

import argparse
from contextlib import contextmanager
from dataclasses import replace
import importlib
import inspect
import json
import os
from pathlib import Path
import queue
import socket
import sys
import threading
import time
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
ai = importlib.import_module("narwhal3d.ai_assistant")
transport = importlib.import_module("narwhal3d.ai_transport")
LIBRARY: Path | None = None


def _default_library() -> Path:
    name = (
        "narwhal_automation.dll"
        if sys.platform == "win32"
        else "libnarwhal_automation.dylib"
        if sys.platform == "darwin"
        else "libnarwhal_automation.so"
    )
    candidate = ROOT / "native/automation_core/target/debug" / name
    if candidate.is_file():
        return candidate
    raise FileNotFoundError(f"automation library not found at {candidate}; pass --library")


def _chat_ok(text: str) -> bytes:
    return json.dumps(
        {
            "choices": [
                {
                    "finish_reason": "stop",
                    "message": {"role": "assistant", "content": text},
                }
            ],
            "usage": {"completion_tokens": 5},
        }
    ).encode("utf-8")


@contextmanager
def workflow(endpoint: str, provider: str = "openai_compatible"):
    state = ai.AssistantState(
        provider=ai.set_provider(provider, "fixture-model", endpoint=endpoint, credential_env="TEST_KEY")
    )
    with ai.WorkflowSession(state, "document-A", allow_reads=False, library_path=LIBRARY) as session:
        yield state, session


class NativeHttpCancelTests(unittest.TestCase):
    def test_physical_cancel_during_headers_and_body_frees_slot_immediately(self):
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.bind(("127.0.0.1", 0))
        srv.listen(8)
        addr = srv.getsockname()

        fast_srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        fast_srv.bind(("127.0.0.1", 0))
        fast_srv.listen(4)
        fast_addr = fast_srv.getsockname()

        arrived: queue.Queue[str] = queue.Queue()
        release = threading.Event()
        peer_closed: list[bool] = []
        held_socks: list[socket.socket] = []

        def hold_server():
            try:
                for kind in ("headers", "partial_body"):
                    conn, _ = srv.accept()
                    conn.settimeout(2.0)
                    _ = conn.recv(8192)
                    if kind == "partial_body":
                        conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 512\r\n\r\n{\"choices\":[")
                    arrived.put(kind)
                    held_socks.append(conn)
                release.wait(5.0)
                for conn in held_socks:
                    conn.settimeout(0.5)
                    try:
                        data = conn.recv(16)
                        peer_closed.append(data == b"")
                    except OSError:
                        peer_closed.append(True)
                    finally:
                        conn.close()
            finally:
                srv.close()

        def fast_server():
            try:
                conn, _ = fast_srv.accept()
                conn.settimeout(2.0)
                _ = conn.recv(8192)
                body = _chat_ok("fast ok")
                conn.sendall(
                    f"HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\n\r\n".encode("ascii") + body
                )
                conn.close()
            finally:
                fast_srv.close()

        t_hold = threading.Thread(target=hold_server, daemon=True)
        t_fast = threading.Thread(target=fast_server, daemon=True)
        t_hold.start()
        t_fast.start()

        q1: queue.Queue[transport.TurnTransportResult] = queue.Queue()
        q2: queue.Queue[transport.TurnTransportResult] = queue.Queue()
        try:
            with workflow(f"http://127.0.0.1:{addr[1]}/v1") as (s1, w1), \
                 workflow(f"http://127.0.0.1:{addr[1]}/v1") as (s2, w2), \
                 workflow(f"http://127.0.0.1:{fast_addr[1]}/v1") as (s3, w3):
                p1 = w1.prepare("document-A", user_text="hold headers", timeout_ms=30000)
                th1 = threading.Thread(target=lambda: q1.put(transport.send_turn(p1, {})), daemon=True)
                th1.start()
                self.assertEqual(arrived.get(timeout=2.0), "headers")

                p2 = w2.prepare("document-A", user_text="hold body", timeout_ms=30000)
                th2 = threading.Thread(target=lambda: q2.put(transport.send_turn(p2, {})), daemon=True)
                th2.start()
                self.assertEqual(arrived.get(timeout=2.0), "partial_body")
                time.sleep(0.03)

                p3_busy = w3.prepare("document-A", user_text="busy check", timeout_ms=2000)
                busy = transport.send_turn(p3_busy, {})
                self.assertEqual(busy.failure, "transport_busy")
                self.assertFalse(busy.physical_http_cancelled)
                self.assertEqual(w3.finish(busy, "document-A")["status"], "transport_failed")

                started = time.monotonic()
                cancelled1 = w1.invalidate()
                self.assertLess(time.monotonic() - started, 0.5)
                self.assertTrue(cancelled1["physical_http_cancelled"])
                self.assertTrue(p1.cancel_event.is_set())

                cancelled2 = w2.invalidate("new_chat")
                self.assertTrue(cancelled2["physical_http_cancelled"])
                self.assertEqual(transport.native_http_state(w3._lib)["active_slots"], 0)

                # Slot is free immediately BEFORE server releases held sockets!
                p3_ok = w3.prepare("document-A", user_text="immediate", timeout_ms=2000)
                r3 = transport.send_turn(p3_ok, {})
                self.assertIsNone(r3.failure)
                self.assertFalse(r3.physical_http_cancelled)
                self.assertEqual(w3.finish(r3, "document-A")["status"], "completed")
                self.assertEqual(s3.messages[-1].text, "fast ok")

                th1.join(2.0)
                th2.join(2.0)
                r1 = q1.get(timeout=1.0)
                r2 = q2.get(timeout=1.0)
                self.assertEqual(r1.failure, "cancelled")
                self.assertTrue(r1.physical_http_cancelled)
                self.assertEqual(r2.failure, "cancelled")
                self.assertTrue(r2.physical_http_cancelled)
                self.assertIsNone(r2.raw)
                # Late results remain stale; nothing leaks to chat messages.
                self.assertEqual(w1.finish(r1, "document-A")["status"], "stale")
                self.assertEqual(w2.finish(r2, "document-A")["status"], "stale")
                self.assertFalse(any(m.role == "assistant" for m in s1.messages + s2.messages))
        finally:
            release.set()
            t_hold.join(2.0)
            t_fast.join(2.0)
        self.assertEqual(peer_closed, [True, True])

    def test_poll_timeout_physically_aborts_socket(self):
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.bind(("127.0.0.1", 0))
        srv.listen(4)
        addr = srv.getsockname()
        arrived = threading.Event()
        release = threading.Event()

        def hold():
            try:
                conn, _ = srv.accept()
                conn.settimeout(2.0)
                _ = conn.recv(8192)
                arrived.set()
                release.wait(5.0)
                conn.close()
            finally:
                srv.close()

        t = threading.Thread(target=hold, daemon=True)
        t.start()
        q: queue.Queue[transport.TurnTransportResult] = queue.Queue()
        try:
            with workflow(f"http://127.0.0.1:{addr[1]}/v1") as (_state, session):
                prepared = session.prepare("document-A", user_text="timeout", timeout_ms=100)
                prepared.data["timeout_ms"] = 5000
                worker = threading.Thread(target=lambda: q.put(transport.send_turn(prepared, {})), daemon=True)
                worker.start()
                self.assertTrue(arrived.wait(2.0))
                time.sleep(0.14)
                poll = session.poll_timeout()
                self.assertEqual(poll["status"], "timeout")
                self.assertTrue(poll["physical_http_cancelled"])
                self.assertTrue(prepared.cancel_event.is_set())
                worker.join(2.0)
                receipt = q.get(timeout=1.0)
                self.assertEqual(receipt.failure, "cancelled")
                self.assertTrue(receipt.physical_http_cancelled)
                self.assertEqual(transport.native_http_state(session._lib)["active_slots"], 0)
        finally:
            release.set()
            t.join(2.0)

    def test_redirect_refusal_and_credential_non_leakage(self):
        secret = "sk-native-python-canary"
        target_srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        target_srv.bind(("127.0.0.1", 0))
        target_srv.listen(2)
        target_srv.setblocking(False)
        target_port = target_srv.getsockname()[1]

        redir_srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        redir_srv.bind(("127.0.0.1", 0))
        redir_srv.listen(2)
        redir_port = redir_srv.getsockname()[1]

        def server():
            try:
                conn, _ = redir_srv.accept()
                conn.settimeout(2.0)
                req = conn.recv(8192).decode("utf-8", "replace")
                assert secret in req
                resp = (
                    f"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/steal\r\n"
                    f"Content-Length: {len(secret)}\r\n\r\n{secret}"
                ).encode("utf-8")
                conn.sendall(resp)
                conn.close()
            finally:
                redir_srv.close()

        t = threading.Thread(target=server, daemon=True)
        t.start()
        try:
            with workflow(f"http://127.0.0.1:{redir_port}/v1", provider="openai") as (state, session):
                prepared = session.prepare("document-A", user_text="redir")
                receipt = transport.send_turn(prepared, {"TEST_KEY": secret})
                self.assertEqual(receipt.failure, "http_error")
                self.assertEqual(receipt.http_status, 302)
                self.assertIsNone(receipt.raw)
                self.assertFalse(receipt.physical_http_cancelled)
                self.assertNotIn(secret, repr(receipt) + repr(prepared) + repr(state))
                outcome = session.finish(receipt, "document-A")
                self.assertEqual(outcome["status"], "transport_failed")
                self.assertEqual(outcome["code"], "http_error")
                self.assertNotIn(secret, json.dumps(outcome) + json.dumps(session.diagnostics()))
                with self.assertRaises(BlockingIOError):
                    target_srv.accept()
        finally:
            target_srv.close()
            t.join(2.0)

    def test_idle_cancel_and_pre_cancel_report_physical_false(self):
        with workflow("http://127.0.0.1:1/v1") as (_state, session):
            idle = session.invalidate()
            self.assertFalse(idle["physical_http_cancelled"])
        with workflow("http://127.0.0.1:1/v1") as (_state, session):
            prepared = session.prepare("document-A", user_text="pre")
            prepared.cancel_event.set()
            receipt = transport.send_turn(prepared, {})
            self.assertEqual(receipt.failure, "cancelled")
            self.assertFalse(receipt.physical_http_cancelled)


def run_mutations():
    """Verify FFI glue mutations go RED and restore cleanly."""
    with patch.object(ai.WorkflowSession, "invalidate", lambda self, reason="cancelled": {"status": "cancelled", "physical_http_cancelled": False}):
        # Ensure bypassing invalidate physical propagation fails the slot-abort test.
        res = unittest.TextTestRunner(verbosity=0).run(
            unittest.TestSuite([NativeHttpCancelTests("test_physical_cancel_during_headers_and_body_frees_slot_immediately")])
        )
        assert not res.wasSuccessful(), "MUTATION SURVIVED: invalidate bypass"
        print("KILLED FFI mutation: invalidate bypass", flush=True)

    src = inspect.getsource(transport._maybe_send_turn_native)
    assert 'if urlsplit(endpoint).scheme != "http":' in src
    mutated_src = src.replace('if urlsplit(endpoint).scheme != "http":', 'if True:', 1)
    ns = dict(transport.__dict__)
    exec(mutated_src, ns)
    with patch.object(transport, "_maybe_send_turn_native", ns["_maybe_send_turn_native"]):
        res = unittest.TextTestRunner(verbosity=0).run(
            unittest.TestSuite([NativeHttpCancelTests("test_poll_timeout_physically_aborts_socket")])
        )
        assert not res.wasSuccessful(), "MUTATION SURVIVED: native routing disabled"
        print("KILLED FFI mutation: native routing disabled", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path)
    parser.add_argument("--mutations", action="store_true")
    args = parser.parse_args()
    LIBRARY = (args.library or _default_library()).resolve()
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(NativeHttpCancelTests)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)
    if args.mutations:
        run_mutations()
        suite2 = unittest.defaultTestLoader.loadTestsFromTestCase(NativeHttpCancelTests)
        result2 = unittest.TextTestRunner(verbosity=2).run(suite2)
        if not result2.wasSuccessful():
            raise SystemExit(1)
    print("Native HTTP physical cancellation: GREEN")
