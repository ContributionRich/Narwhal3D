#!/usr/bin/env python3
"""OURS: Windows authenticated loopback MCP transport E2E & contract tests.

Exercises the real compiled `narwhal-automation.exe` binary on Windows MSVC
plus cross-platform contract tests for the Windows loopback helpers in
`scripts/narwhal_mcp.py`. The application side refuses automation on Windows until the
native pump is qualified there (A7).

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
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
import uuid

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SERVER = ROOT / "native/automation_core/target/debug/narwhal-automation.exe"
SERVER: Path = DEFAULT_SERVER
SERVER_EXPLICIT = False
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
    "narwhal.capabilities",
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
        try:
            self.cli._planner_binary()
        except self.cli.LaunchError:
            if os.environ.get("NARWHAL_REQUIRE_MCP_LAUNCH_PLANNER") == "1":
                self.fail("native launch planner unavailable in qualification run; "
                          "stage it at artifacts/automation/<key>/ first")
            self.skipTest("native launch planner unavailable; build native/automation_core first")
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
                    "PYTHONHOME": r"C:\evil",
                    "LD_PRELOAD": r"C:\evil.dll",
                    "BASH_ENV": r"C:\evil",
                    "DISPLAY": ":evil",
                    "HOME": r"C:\evil-home",
                    "NARWHAL_AUTOMATION_SERVER": r"C:\evil.exe",
                    "NARWHAL_GEOMETRY_CORE": r"C:\evil.dll",
                },
                bridge_addr="127.0.0.1:41234",
                lifetime_addr="127.0.0.1:41235",
                token=TOKEN,
            )
            self.assertNotIn("OPENAI_API_KEY", env)
            self.assertNotIn("PYTHONPATH", env)
            self.assertNotIn("PYTHONHOME", env)
            self.assertNotIn("LD_PRELOAD", env)
            self.assertNotIn("BASH_ENV", env)
            self.assertNotIn("DISPLAY", env)
            self.assertNotIn("HOME", env)
            self.assertNotIn("NARWHAL_AUTOMATION_SERVER", env)
            self.assertNotIn("NARWHAL_GEOMETRY_CORE", env)
            self.assertNotIn("NARWHAL_AUTOMATION_FD", env)
            self.assertEqual(env["SYSTEMROOT"], r"C:\Windows")
            self.assertEqual(env["NARWHAL_AUTOMATION_ADDR"], "127.0.0.1:41234")
            self.assertEqual(env["NARWHAL_AUTOMATION_LIFETIME_ADDR"], "127.0.0.1:41235")
            self.assertEqual(env["NARWHAL_AUTOMATION_TOKEN"], TOKEN)
            self.assertEqual(env["NARWHAL_AUTOMATION_SESSION"], SESSION)
            # Fixed Windows PATH: bundled bin first, then System32, then the
            # Windows root, joined by the host path separator.
            sep = self.cli.os.pathsep
            self.assertTrue(env["PATH"].startswith(
                str(root / "runtime" / "windows-x86_64" / "bin") + sep))
            self.assertIn("System32", env["PATH"])
            self.assertTrue(env["PATH"].endswith(sep + r"C:\Windows"))

    def test_launcher_accept_single_peer_and_refuse_wrong_token(self):
        import io
        import shutil
        self.assertFalse(hasattr(self.cli, "_bind_loopback_listener"))
        self.assertFalse(hasattr(self.cli, "_accept_authenticated_peer"))
        rt_stub = self.cli.Runtime(ROOT, ROOT, ROOT, ROOT, "windows-x86_64", "0.4.15")
        with patch.object(self.cli, "is_windows", return_value=False), self.cli.PrivateConfig() as cfg:
            with self.assertRaisesRegex(self.cli.LaunchError, "win32"):
                self.cli._supervise_windows(rt_stub, cfg, io.BytesIO(b""), io.BytesIO(), io.StringIO())
        with patch.object(self.cli, "is_windows", return_value=True), \
             patch.object(self.cli, "_planner_binary", side_effect=self.cli.LaunchError(
                 "required bundled executable missing; ask Main to package the automation runtime")):
            with self.cli.PrivateConfig() as cfg_missing:
                with self.assertRaisesRegex(self.cli.LaunchError, "required bundled executable missing"):
                    self.cli._supervise_windows(rt_stub, cfg_missing, io.BytesIO(b""), io.BytesIO(), io.StringIO())
                self.assertFalse(cfg_missing.launch_attempted)
            self.assertFalse(cfg_missing.path.exists())

        if SERVER_EXPLICIT:
            if not SERVER.is_file():
                self.fail(f"explicit --server binary missing: {SERVER}")
            supervisor = SERVER
        else:
            try:
                supervisor = self.cli._planner_binary()
            except self.cli.LaunchError:
                if SERVER.is_file():
                    supervisor = SERVER
                elif os.environ.get("NARWHAL_REQUIRE_MCP_LAUNCH_PLANNER") == "1":
                    self.fail("native launch supervisor unavailable in qualification run; "
                              "stage it at artifacts/automation/<key>/ first")
                else:
                    self.skipTest("native launch supervisor unavailable; build native/automation_core first")

        def make_exec(d: Path, name: str, body: str) -> Path:
            py = d / f"{name}.py"
            py.write_text(body, encoding="utf-8")
            if sys.platform == "win32":
                cmd = d / f"{name}.cmd"
                cmd.write_text(f'@echo off\r\n"{sys.executable}" "{py}" %*\r\n', encoding="utf-8")
                return cmd
            sh = d / name
            sh.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
            sh.chmod(0o700)
            return sh

        app_py = (
            'import os, pathlib, socket, sys, time\n'
            'cwd = pathlib.Path.cwd()\n'
            'assert "OPENAI_API_KEY" not in os.environ and "PYTHONPATH" not in os.environ\n'
            'mode = (cwd / "mode.txt").read_text().strip()\n'
            'h, p = os.environ["NARWHAL_AUTOMATION_ADDR"].split(":")\n'
            'lh, lp = os.environ["NARWHAL_AUTOMATION_LIFETIME_ADDR"].split(":")\n'
            'tok, nonce = os.environ["NARWHAL_AUTOMATION_TOKEN"], os.environ["NARWHAL_AUTOMATION_SESSION"]\n'
            'def rl(s):\n'
            '    b = bytearray()\n'
            '    while (c := s.recv(1)) and c != b"\\n": b.extend(c)\n'
            '    return bytes(b)\n'
            'if mode in ("prefix_extra", "wrong_token"):\n'
            '    t = tok + "EXTRA" if mode == "prefix_extra" else ("0" * 64)\n'
            '    with socket.create_connection((h, int(p)), timeout=3) as s:\n'
            '        s.settimeout(1.0)\n'
            '        s.sendall(b"narwhal-automation-auth-v1 " + t.encode() + b"\\n")\n'
            '        try: ack = s.recv(128)\n'
            '        except OSError: ack = b""\n'
            '        (cwd / "ack.bin").write_bytes(ack)\n'
            '    sys.exit(0)\n'
            'with socket.create_connection((h, int(p)), timeout=3) as s:\n'
            '    s.settimeout(3.0)\n'
            '    s.sendall(b"narwhal-automation-auth-v1 " + tok.encode() + b"\\n")\n'
            '    assert rl(s) == b"narwhal-automation-auth-ok-v1 " + tok.encode()\n'
            '    try: socket.create_connection((h, int(p)), timeout=0.5).close(); (cwd / "p2.txt").write_text("0")\n'
            '    except OSError: (cwd / "p2.txt").write_text("1")\n'
            '    with socket.create_connection((lh, int(lp)), timeout=3) as ls:\n'
            '        ls.settimeout(3.0)\n'
            '        ls.sendall(b"narwhal-automation-auth-v1 " + tok.encode() + b"\\n")\n'
            '        assert rl(ls) == b"narwhal-automation-auth-ok-v1 " + tok.encode()\n'
            '        s.sendall(b"narwhal-automation-ready-v1 " + nonce.encode() + b"\\n")\n'
            '        if rl(s): s.sendall(b\'{"pong":1}\\n\')\n'
            '        time.sleep(0.5)\n'
        )
        srv_py = (
            'import os, pathlib, socket, sys\n'
            'cwd = pathlib.Path.cwd()\n'
            'assert "OPENAI_API_KEY" not in os.environ and "PYTHONPATH" not in os.environ\n'
            '(cwd / "srv.mark").write_text("1")\n'
            'print("SECRET_CANARY=private", file=sys.stderr, flush=True)\n'
            'print("narwhal automation: initialization_failed", file=sys.stderr, flush=True)\n'
            'h, p = os.environ["NARWHAL_AUTOMATION_ADDR"].split(":")\n'
            'tok = os.environ["NARWHAL_AUTOMATION_TOKEN"]\n'
            'with socket.create_connection((h, int(p)), timeout=3) as s:\n'
            '    s.settimeout(3.0)\n'
            '    s.sendall(b"narwhal-automation-auth-v1 " + tok.encode() + b"\\n")\n'
            '    a = bytearray()\n'
            '    while (c := s.recv(1)) and c != b"\\n": a.extend(c)\n'
            '    assert bytes(a) == b"narwhal-automation-auth-ok-v1 " + tok.encode()\n'
            '    if (line := sys.stdin.buffer.readline()):\n'
            '        s.sendall(line)\n'
            '        r = bytearray()\n'
            '        while (c := s.recv(1)):\n'
            '            r.extend(c)\n'
            '            if c == b"\\n": break\n'
            '        sys.stdout.buffer.write(bytes(r)); sys.stdout.buffer.flush()\n'
        )

        def run_case(mode: str, payload: bytes):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "launch").mkdir()
                (root / "launch/bootstrap.py").write_text("#\n", encoding="utf-8")
                (root / "mode.txt").write_text(mode, encoding="utf-8")
                rt = self.cli.Runtime(
                    root, make_exec(root, "app", app_py), make_exec(root, "srv", srv_py),
                    root / "launch/bootstrap.py", "windows-x86_64", "0.4.15-test",
                )
                err_buf, out_buf = io.StringIO(), io.BytesIO()
                r_fd, w_fd = os.pipe()
                with os.fdopen(r_fd, "rb", buffering=0) as in_s, os.fdopen(w_fd, "wb", buffering=0) as in_w:
                    if payload:
                        in_w.write(payload)
                    with patch.object(self.cli, "is_windows", return_value=True), \
                         patch.object(self.cli, "_planner_binary", return_value=supervisor), \
                         patch.dict(os.environ, {"OPENAI_API_KEY": "private-canary", "PYTHONPATH": r"C:\evil"}):
                        with self.cli.PrivateConfig() as cfg:
                            self.addCleanup(shutil.rmtree, cfg.path, True)
                            t0 = time.monotonic()
                            if mode == "valid":
                                rc = self.cli._supervise_windows(rt, cfg, in_s, out_buf, err_buf, 5.0)
                                self.assertEqual(rc, 0)
                                self.assertTrue(cfg.launch_attempted)
                            else:
                                with self.assertRaisesRegex(self.cli.LaunchError, "authentication"):
                                    self.cli._supervise_windows(rt, cfg, in_s, out_buf, err_buf, 5.0)
                                self.assertLess(time.monotonic() - t0, 2.0)
                if mode == "valid":
                    self.assertEqual(out_buf.getvalue(), b'{"pong":1}\n')
                    self.assertEqual((root / "p2.txt").read_text(), "1")
                    self.assertIn("narwhal automation: initialization_failed", err_buf.getvalue())
                    self.assertNotIn("SECRET_CANARY", err_buf.getvalue())
                    self.assertNotIn("private-canary", err_buf.getvalue())
                else:
                    self.assertEqual((root / "ack.bin").read_bytes(), b"")
                    self.assertFalse((root / "srv.mark").exists())

        run_case("valid", b'{"ping":1}\n')
        run_case("prefix_extra", b"")
        run_case("wrong_token", b"")

    def test_missing_planner_refuses_launch_and_cleans_unused_private_config(self):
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
            with patch.object(self.cli, "ROOT", root), \
                 patch.object(self.cli.sys, "platform", "win32"), \
                 patch.object(self.cli.platform, "machine", return_value="AMD64"):
                with self.cli.PrivateConfig() as cfg:
                    unused_path = cfg.path
                    self.addCleanup(lambda p=unused_path: self.cli.shutil.rmtree(p, ignore_errors=True))
                    self.assertTrue(unused_path.is_dir())
                    with self.assertRaisesRegex(self.cli.LaunchError, "required bundled executable missing"):
                        self.cli.supervise(rt, cfg, io.BytesIO(), io.BytesIO(), io.StringIO())
                self.assertFalse(unused_path.exists())

                # Attempted launch without planner fails closed and retains directory.
                ambiguous = self.cli.PrivateConfig()
                ambiguous.launch_attempted = True
                self.addCleanup(lambda p=ambiguous.path: self.cli.shutil.rmtree(p, ignore_errors=True))
                with self.assertRaisesRegex(self.cli.LaunchError, "required bundled executable missing"):
                    ambiguous.__exit__(None, None, None)
                self.assertTrue(ambiguous.path.exists())

            # Malformed planner reply still fails closed even on unused config.
            malformed = self.cli.PrivateConfig()
            self.addCleanup(lambda p=malformed.path: self.cli.shutil.rmtree(p, ignore_errors=True))
            with patch.object(self.cli, "_planner_rpc", side_effect=self.cli.LaunchError("native launch planner failed")):
                with self.assertRaisesRegex(self.cli.LaunchError, "native launch planner failed"):
                    malformed.__exit__(None, None, None)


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
    parser.add_argument("--server", type=Path, default=None)
    args, remaining = parser.parse_known_args()
    if args.server is not None:
        SERVER = args.server.resolve()
        SERVER_EXPLICIT = True
    else:
        SERVER = DEFAULT_SERVER.resolve()
    unittest.main(argv=[sys.argv[0], *remaining], verbosity=2)
