#!/usr/bin/env python3
"""OURS: Windows authenticated loopback MCP transport E2E & contract tests.

Exercises the real compiled `narwhal-automation.exe` binary on Windows MSVC
plus cross-platform contract tests for the Windows loopback helpers in
`scripts/narwhal_mcp.py` and `narwhal3d/automation_host.py`.

Run on Windows:
    python -B spike/test_automation_windows_transport.py
"""
from __future__ import annotations

import argparse
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from unittest.mock import patch
import uuid

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SERVER = ROOT / "native/automation_core/target/debug/narwhal-automation.exe"
SERVER: Path = DEFAULT_SERVER
SESSION = "0123456789abcdef" * 2
TOKEN = "fedcba9876543210" * 4
WRONG_TOKEN = "0011223344556677" * 4
AUTH_PREFIX = b"narwhal-automation-auth-v1 "
AUTH_OK_PREFIX = b"narwhal-automation-auth-ok-v1 "
LISTEN_PREFIX = b"narwhal-automation-listen-v1 "
TOOLS = {
    "narwhal.application_info",
    "narwhal.document_summary",
    "narwhal.selection_summary",
    "narwhal.object_summary",
    "narwhal.objects",
    "narwhal.layers",
    "narwhal.workspace",
    "narwhal.components",
    "narwhal.operations",
}


def load_module(path: Path, name: str):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def recv_line(sock: socket.socket, limit: int = 65536) -> bytes:
    data = bytearray()
    while True:
        chunk = sock.recv(1)
        if not chunk:
            return bytes(data)
        if chunk == b"\n":
            return bytes(data)
        data.extend(chunk)
        if len(data) > limit:
            raise AssertionError("line exceeded limit")


class StdioMcpClient:
    """Line-delimited JSON-RPC client over a subprocess stdin/stdout pipe."""

    def __init__(self, server: Path, env: dict[str, str]):
        full_env = {
            "SYSTEMROOT": os.environ.get("SYSTEMROOT", r"C:\Windows"),
            "PATH": os.environ.get("PATH", ""),
            "OPENAI_API_KEY": "private-canary",
            **env,
        }
        self.process = subprocess.Popen(
            [str(server)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=full_env,
            bufsize=0,
        )
        self._closed: tuple[int, bytes] | None = None

    def raw(self, frame: bytes):
        assert self.process.stdin is not None
        self.process.stdin.write(frame)
        self.process.stdin.flush()

    def send(self, message: dict):
        self.raw(json.dumps(message, separators=(",", ":")).encode("utf-8") + b"\n")

    def request(self, rid, method: str, params: dict | None = None):
        msg: dict = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            msg["params"] = params
        self.send(msg)

    def receive(self, timeout: float = 8.0) -> dict:
        assert self.process.stdout is not None
        result: list[bytes] = []
        error: list[BaseException] = []

        def reader():
            try:
                line = self.process.stdout.readline()
                result.append(line)
            except BaseException as exc:  # pragma: no cover
                error.append(exc)

        thread = threading.Thread(target=reader, daemon=True)
        thread.start()
        thread.join(timeout=timeout)
        if thread.is_alive():
            raise AssertionError("MCP response timeout")
        if error:
            raise error[0]
        line = result[0]
        if not line:
            raise AssertionError("MCP stdout closed before reply")
        value = json.loads(line.decode("utf-8"))
        assert value.get("jsonrpc") == "2.0", f"non-protocol stdout: {value!r}"
        return value

    def initialize(self):
        self.request(
            "init",
            "initialize",
            {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "narwhal-windows-e2e", "version": "1"},
            },
        )
        reply = self.receive()
        assert reply["id"] == "init"
        assert reply["result"]["protocolVersion"] == "2025-11-25"
        assert set(reply["result"]["capabilities"]) == {"tools"}
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return reply

    def close(self) -> tuple[int, bytes]:
        if self._closed is not None:
            return self._closed
        if self.process.stdin and not self.process.stdin.closed:
            self.process.stdin.close()
        try:
            rc = self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            rc = self.process.wait(timeout=5)
            raise AssertionError("server failed to stop after stdin EOF")
        stderr = self.process.stderr.read() if self.process.stderr else b""
        if self.process.stderr:
            self.process.stderr.close()
        if self.process.stdout:
            self.process.stdout.close()
        assert b"private-canary" not in stderr
        assert TOKEN.encode() not in stderr
        assert SESSION.encode() not in stderr
        self._closed = (rc, stderr)
        return self._closed


class LoopbackContractTests(unittest.TestCase):
    """Cross-platform contract tests for Windows loopback helpers."""

    def setUp(self):
        self.cli_name = "_win_cli_test_" + uuid.uuid4().hex
        self.cli = load_module(ROOT / "scripts/narwhal_mcp.py", self.cli_name)
        self.addCleanup(lambda: sys.modules.pop(self.cli_name, None))

    def test_windows_runtime_key_and_environment_isolation(self):
        with patch.object(self.cli.sys, "platform", "win32"), \
             patch.object(self.cli.platform, "machine", return_value="AMD64"):
            self.assertEqual(self.cli.runtime_key(), "windows-x86_64")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rt = self.cli.Runtime(
                root,
                root / "tools/blender-patched/blender.exe",
                root / "runtime/windows-x86_64/bin/narwhal-automation.exe",
                root / "launch/bootstrap.py",
                "windows-x86_64",
                "0.4.6-test",
            )
            env = self.cli.application_environment(
                rt,
                root / "private",
                None,
                SESSION,
                {
                    "SYSTEMROOT": r"C:\Windows",
                    "OPENAI_API_KEY": "private-canary",
                    "PYTHONPATH": r"C:\evil",
                    "NARWHAL_GEOMETRY_CORE": r"C:\evil.dll",
                },
                bridge_addr="127.0.0.1:41234",
                lifetime_addr="127.0.0.1:41235",
                token=TOKEN,
            )
            self.assertNotIn("OPENAI_API_KEY", env)
            self.assertNotIn("PYTHONPATH", env)
            self.assertNotIn("NARWHAL_GEOMETRY_CORE", env)
            self.assertNotIn("NARWHAL_AUTOMATION_FD", env)
            self.assertEqual(env["NARWHAL_AUTOMATION_ADDR"], "127.0.0.1:41234")
            self.assertEqual(env["NARWHAL_AUTOMATION_LIFETIME_ADDR"], "127.0.0.1:41235")
            self.assertEqual(env["NARWHAL_AUTOMATION_TOKEN"], TOKEN)
            self.assertEqual(env["NARWHAL_AUTOMATION_SESSION"], SESSION)

    def test_launcher_accept_single_peer_and_refuse_wrong_token(self):
        listener, addr = self.cli._bind_loopback_listener()
        host, port_s = addr.split(":")
        self.assertEqual(host, "127.0.0.1")
        port = int(port_s)
        self.assertGreater(port, 0)

        def good_peer():
            with socket.create_connection((host, port), timeout=3) as sock:
                sock.sendall(AUTH_PREFIX + TOKEN.encode("ascii") + b"\n")
                ack = recv_line(sock)
                assert ack == AUTH_OK_PREFIX + TOKEN.encode("ascii"), ack

        t = threading.Thread(target=good_peer, daemon=True)
        t.start()
        conn = self.cli._accept_authenticated_peer(listener, TOKEN, time.monotonic() + 3.0)
        try:
            t.join(timeout=3)
            self.assertFalse(t.is_alive())
            # Listener must be closed immediately after single-peer accept.
            with self.assertRaises(OSError):
                socket.create_connection((host, port), timeout=0.5)
        finally:
            conn.close()

        # Wrong token must fail closed and close listener.
        listener2, addr2 = self.cli._bind_loopback_listener()
        host2, port2_s = addr2.split(":")
        port2 = int(port2_s)

        def bad_peer():
            try:
                with socket.create_connection((host2, port2), timeout=3) as sock:
                    sock.sendall(AUTH_PREFIX + WRONG_TOKEN.encode("ascii") + b"\n")
                    sock.recv(16)
            except OSError:
                pass

        t2 = threading.Thread(target=bad_peer, daemon=True)
        t2.start()
        with self.assertRaisesRegex(self.cli.LaunchError, "authentication"):
            self.cli._accept_authenticated_peer(listener2, TOKEN, time.monotonic() + 3.0)
        t2.join(timeout=3)

    @unittest.skipUnless(sys.platform == "win32", "Windows host attachment requires win32")
    def test_windows_host_attach_and_read_only_bridge(self):
        pkg_name = "_win_host_test_" + uuid.uuid4().hex
        pkg = types.ModuleType(pkg_name)
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules[pkg_name] = pkg
        host_mod = load_module(ROOT / "narwhal3d/automation_host.py", pkg_name + ".automation_host")
        app = types.SimpleNamespace(model=types.SimpleNamespace(file=object()))
        state_mod = types.ModuleType(pkg_name + ".state")
        state_mod.app_state = app
        sys.modules[state_mod.__name__] = state_mod
        pkg.state = state_mod
        callbacks = set()
        timers = types.SimpleNamespace(
            is_registered=lambda cb: cb in callbacks,
            register=lambda cb, **_kw: callbacks.add(cb),
            unregister=lambda cb: callbacks.discard(cb),
        )
        bpy = types.SimpleNamespace(app=types.SimpleNamespace(timers=timers, version_string="5.2.2"))
        bridge_listener, bridge_addr = self.cli._bind_loopback_listener()
        life_listener, life_addr = self.cli._bind_loopback_listener()
        accepted: dict[str, socket.socket] = {}

        def accept_both():
            accepted["bridge"] = self.cli._accept_authenticated_peer(
                bridge_listener, TOKEN, time.monotonic() + 5.0
            )
            accepted["life"] = self.cli._accept_authenticated_peer(
                life_listener, TOKEN, time.monotonic() + 5.0
            )

        t = threading.Thread(target=accept_both, daemon=True)
        t.start()
        try:
            with patch.dict(sys.modules, {"bpy": bpy}), patch.dict(
                os.environ,
                {
                    "NARWHAL_AUTOMATION_OPT_IN": host_mod.OPT_IN,
                    "NARWHAL_AUTOMATION_ADDR": bridge_addr,
                    "NARWHAL_AUTOMATION_LIFETIME_ADDR": life_addr,
                    "NARWHAL_AUTOMATION_TOKEN": TOKEN,
                    "NARWHAL_AUTOMATION_SESSION": SESSION,
                    "NARWHAL_AUTOMATION_ROOT": str(ROOT),
                    "NARWHAL3D_VERSION": "0.4.6-test",
                    "NARWHAL3D_UI_READY": "1",
                },
                clear=True,
            ):
                session = host_mod.attach_inherited(app, "0.4.6-test")
                t.join(timeout=5)
                self.assertIsNotNone(session)
                self.assertNotIn("NARWHAL_AUTOMATION_TOKEN", os.environ)
                session.pump()
                peer = accepted["bridge"]
                peer.settimeout(3.0)
                self.assertEqual(
                    recv_line(peer), host_mod.READY_PREFIX + SESSION.encode("ascii")
                )
                peer.sendall(
                    json.dumps(
                        {
                            "session": SESSION,
                            "seq": 1,
                            "tool": "narwhal.application_info",
                            "arguments": {},
                        }
                    ).encode("utf-8")
                    + b"\n"
                )
                session.pump()
                reply = json.loads(recv_line(peer).decode("utf-8"))
                self.assertEqual(reply["seq"], 1)
                self.assertEqual(
                    reply["result"]["permissions"], {"read_only": True, "mutations": False}
                )
                host_mod.close()
                self.assertTrue(session.closed)
        finally:
            for sock in accepted.values():
                sock.close()
            bridge_listener.close()
            life_listener.close()
            for name in list(sys.modules):
                if name == pkg_name or name.startswith(pkg_name + "."):
                    del sys.modules[name]


@unittest.skipUnless(sys.platform == "win32", "Windows MSVC binary E2E requires win32")
class WindowsBinaryE2ETests(unittest.TestCase):
    """Real end-to-end tests against compiled `narwhal-automation.exe` on Windows."""

    @classmethod
    def setUpClass(cls):
        if not SERVER.is_file():
            raise AssertionError(
                f"compiled Windows binary missing at {SERVER}; run "
                "`cargo +1.95.0 build --manifest-path native/automation_core/Cargo.toml --bins --locked`"
            )

    @contextlib.contextmanager
    def connector_session(self, *, token: str = TOKEN, reply_token: str | None = None):
        """Start a loopback mock bridge listener and spawn `narwhal-automation.exe` in connect mode."""
        ack_token = token if reply_token is None else reply_token
        listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        host, port = listener.getsockname()
        addr = f"{host}:{port}"
        accepted: list[socket.socket] = []
        auth_error: list[str] = []

        def accept_peer():
            try:
                listener.settimeout(5.0)
                conn, peer = listener.accept()
                listener.close()
                assert peer[0] == "127.0.0.1"
                conn.settimeout(5.0)
                line = recv_line(conn)
                if line != AUTH_PREFIX + token.encode("ascii"):
                    auth_error.append("unexpected_client_token")
                    conn.close()
                    return
                conn.sendall(AUTH_OK_PREFIX + ack_token.encode("ascii") + b"\n")
                accepted.append(conn)
            except OSError as exc:
                auth_error.append(str(exc))
            finally:
                listener.close()

        thread = threading.Thread(target=accept_peer, daemon=True)
        thread.start()
        client = StdioMcpClient(
            SERVER,
            {
                "NARWHAL_AUTOMATION_ADDR": addr,
                "NARWHAL_AUTOMATION_TOKEN": token,
                "NARWHAL_AUTOMATION_SESSION": SESSION,
            },
        )
        try:
            thread.join(timeout=5)
            yield client, (accepted[0] if accepted else None), auth_error
        finally:
            for conn in accepted:
                conn.close()
            listener.close()
            client.close()

    def test_valid_read_only_mcp_initialize_tools_call_and_clean_teardown(self):
        with self.connector_session() as (client, bridge, auth_error):
            self.assertEqual(auth_error, [])
            self.assertIsNotNone(bridge)
            client.initialize()
            client.request(1, "tools/list")
            listed = client.receive()
            self.assertEqual(listed["id"], 1)
            tools = listed["result"]["tools"]
            self.assertEqual({t["name"] for t in tools}, TOOLS)
            for tool in tools:
                self.assertTrue(tool["annotations"]["readOnlyHint"])
                self.assertFalse(tool["annotations"]["openWorldHint"])
                self.assertFalse(tool["inputSchema"]["additionalProperties"])

            # Valid read-only tool call over loopback TCP bridge.
            client.request(
                2, "tools/call", {"name": "narwhal.document_summary", "arguments": {}}
            )
            req = json.loads(recv_line(bridge).decode("utf-8"))
            self.assertEqual(
                req,
                {
                    "session": SESSION,
                    "seq": 1,
                    "tool": "narwhal.document_summary",
                    "arguments": {},
                },
            )
            bridge.sendall(
                json.dumps(
                    {"session": SESSION, "seq": 1, "result": {"object_count": 7}}
                ).encode("utf-8")
                + b"\n"
            )
            reply = client.receive()
            self.assertEqual(reply["id"], 2)
            self.assertEqual(reply["result"]["structuredContent"], {"object_count": 7})

            # Read-only policy: mutation tool refused before reaching bridge.
            client.request(
                3, "tools/call", {"name": "narwhal.execute", "arguments": {"command": "Delete"}}
            )
            refusal = client.receive()
            self.assertEqual(refusal["error"]["code"], -32602)

            # Local operations catalog requires no bridge round-trip.
            client.request(4, "tools/call", {"name": "narwhal.operations", "arguments": {}})
            ops = client.receive()
            self.assertEqual(ops["id"], 4)
            self.assertIn("operations", ops["result"]["structuredContent"])

            # Clean stdin EOF teardown must close bridge socket immediately.
            client.process.stdin.close()
            self.assertEqual(client.process.wait(timeout=5), 0)
            self.assertEqual(bridge.recv(1), b"")

    def test_wrong_and_missing_bearer_token_refused(self):
        # Missing token env var -> immediate exit 1, empty stdout.
        for bad_env in (
            {},
            {"NARWHAL_AUTOMATION_SESSION": SESSION},
            {
                "NARWHAL_AUTOMATION_SESSION": SESSION,
                "NARWHAL_AUTOMATION_ADDR": "127.0.0.1:45678",
            },
            {
                "NARWHAL_AUTOMATION_SESSION": SESSION,
                "NARWHAL_AUTOMATION_TOKEN": "not-hex",
                "NARWHAL_AUTOMATION_ADDR": "127.0.0.1:45678",
            },
        ):
            res = subprocess.run(
                [str(SERVER)],
                input=b"",
                capture_output=True,
                env={
                    "SYSTEMROOT": os.environ.get("SYSTEMROOT", r"C:\Windows"),
                    "OPENAI_API_KEY": "private-canary",
                    **bad_env,
                },
                timeout=5,
            )
            self.assertEqual(res.returncode, 1)
            self.assertEqual(res.stdout, b"")
            self.assertNotIn(b"private-canary", res.stderr)

        # Peer replies with wrong bearer token -> connector refuses (mutual auth).
        with self.connector_session(token=TOKEN, reply_token=WRONG_TOKEN) as (
            client,
            _bridge,
            _err,
        ):
            rc, stderr = client.close()
            self.assertEqual(rc, 1)
            self.assertIn(b"bridge_auth_failed", stderr)

    def test_non_loopback_address_refused(self):
        for bad_addr in (
            "0.0.0.0:12345",
            "192.168.1.10:12345",
            "127.0.0.2:12345",
            "[::1]:12345",
            "localhost:12345",
            "127.0.0.1:0",
        ):
            with self.subTest(addr=bad_addr):
                res = subprocess.run(
                    [str(SERVER)],
                    input=b"",
                    capture_output=True,
                    env={
                        "SYSTEMROOT": os.environ.get("SYSTEMROOT", r"C:\Windows"),
                        "NARWHAL_AUTOMATION_SESSION": SESSION,
                        "NARWHAL_AUTOMATION_TOKEN": TOKEN,
                        "NARWHAL_AUTOMATION_ADDR": bad_addr,
                    },
                    timeout=5,
                )
                self.assertEqual(res.returncode, 1)
                self.assertEqual(res.stdout, b"")
                self.assertIn(b"non_loopback_addr", res.stderr)

    def test_oversized_and_malformed_frame_refused(self):
        with self.connector_session() as (client, _bridge, _err):
            client.initialize()
            for frame in (
                b"{not-json}\n",
                b'{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}\n',
                b'{"jsonrpc":"2.0","id":null,"method":"ping"}\n',
            ):
                client.raw(frame)
                self.assertIn("error", client.receive())
            # Oversized frame (> 65535 bytes) triggers -32700 and terminates cleanly.
            client.raw(b"x" * 65536 + b"\n")
            self.assertEqual(client.receive()["error"]["code"], -32700)
            self.assertEqual(client.process.wait(timeout=5), 0)

    def test_bridge_disconnect_teardown(self):
        with self.connector_session() as (client, bridge, _err):
            client.initialize()
            client.request(
                1, "tools/call", {"name": "narwhal.document_summary", "arguments": {}}
            )
            _ = recv_line(bridge)
            bridge.close()
            reply = client.receive()
            self.assertTrue(reply["result"]["isError"])

    def test_listener_mode_single_peer_and_wrong_token_refusal(self):
        # 1) Valid single-peer listener mode on 127.0.0.1:0.
        client = StdioMcpClient(
            SERVER,
            {
                "NARWHAL_AUTOMATION_LISTEN": "1",
                "NARWHAL_AUTOMATION_TOKEN": TOKEN,
                "NARWHAL_AUTOMATION_SESSION": SESSION,
            },
        )
        try:
            assert client.process.stderr is not None
            announce = client.process.stderr.readline()
            self.assertTrue(announce.startswith(LISTEN_PREFIX), announce)
            addr_text = announce[len(LISTEN_PREFIX) :].decode("ascii").strip()
            host, port_s = addr_text.split(":")
            self.assertEqual(host, "127.0.0.1")
            port = int(port_s)
            with socket.create_connection((host, port), timeout=5) as peer:
                peer.settimeout(5.0)
                peer.sendall(AUTH_PREFIX + TOKEN.encode("ascii") + b"\n")
                self.assertEqual(recv_line(peer), AUTH_OK_PREFIX + TOKEN.encode("ascii"))
                # Single-peer acceptance: listener must already be closed.
                with self.assertRaises(OSError):
                    socket.create_connection((host, port), timeout=0.5)
                client.initialize()
                client.request(
                    1, "tools/call", {"name": "narwhal.document_summary", "arguments": {}}
                )
                req = json.loads(recv_line(peer).decode("utf-8"))
                self.assertEqual(req["tool"], "narwhal.document_summary")
                peer.sendall(
                    json.dumps(
                        {"session": SESSION, "seq": 1, "result": {"object_count": 3}}
                    ).encode("utf-8")
                    + b"\n"
                )
                reply = client.receive()
                self.assertEqual(reply["result"]["structuredContent"], {"object_count": 3})
        finally:
            rc, _stderr = client.close()
            self.assertEqual(rc, 0)

        # 2) Listener mode refuses wrong bearer token and exits 1.
        client_bad = StdioMcpClient(
            SERVER,
            {
                "NARWHAL_AUTOMATION_LISTEN": "1",
                "NARWHAL_AUTOMATION_TOKEN": TOKEN,
                "NARWHAL_AUTOMATION_SESSION": SESSION,
            },
        )
        try:
            assert client_bad.process.stderr is not None
            announce = client_bad.process.stderr.readline()
            self.assertTrue(announce.startswith(LISTEN_PREFIX), announce)
            addr_text = announce[len(LISTEN_PREFIX) :].decode("ascii").strip()
            host, port_s = addr_text.split(":")
            with socket.create_connection((host, int(port_s)), timeout=5) as rogue:
                rogue.settimeout(3.0)
                rogue.sendall(AUTH_PREFIX + WRONG_TOKEN.encode("ascii") + b"\n")
                try:
                    self.assertEqual(rogue.recv(16), b"")
                except ConnectionResetError:
                    pass
        finally:
            rc, stderr = client_bad.close()
            self.assertEqual(rc, 1)
            self.assertIn(b"bridge_auth_failed", stderr)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, default=DEFAULT_SERVER)
    args, remaining = parser.parse_known_args()
    SERVER = args.server.resolve()
    unittest.main(argv=[sys.argv[0], *remaining], verbosity=2)
