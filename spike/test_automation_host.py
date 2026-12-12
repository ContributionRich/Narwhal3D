"""Pure lifecycle tests: mocked children and native pump ABI + real Unix socketpairs/pipes.

No Blender window, builds, network, provider credentials or user documents.
Run: python3 -B spike/test_automation_host.py
Mutations load only these owned source variants in memory, never edit the tree.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from unittest.mock import Mock, patch
import uuid

ROOT = Path(__file__).resolve().parents[1]
REAL_POPEN = subprocess.Popen  # saved before tests patch subprocess.Popen
NONCE = "ab" * 16
VERSION = "0.4.6-preview.1"


def load(path, name, replacement=None):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    source = path.read_text()
    if replacement:
        old, new = replacement
        assert source.count(old) == 1, old
        source = source.replace(old, new)
    # In-memory mutation loading belongs only to tests, never the target/CLI.
    exec(compile(source, str(path), "exec"), module.__dict__)
    return module


class FakeFn:
    """A ctypes-function stand-in: records argtypes/restype and calls `impl`."""

    def __init__(self, impl):
        self.impl = impl
        self.calls = []

    def __call__(self, *args):
        self.calls.append(args)
        return self.impl(*args)


class FakePumpLibrary:
    """The automation library's host_service ABI, without a runtime host export."""

    def __init__(self, attach_result=7):
        self.attached = []
        self.closed_state = 0
        self.detach_result = 0
        self.narwhal_automation_host_abi = FakeFn(lambda: 1)

        def attach(fd, life, session, session_len, tools, tools_len, callback, userdata):
            self.attached.append((fd, life, session, tools, callback))
            for descriptor in (fd, life):
                os.close(descriptor)        # Rust owns (and here closes) the duplicates.
            return attach_result
        self.narwhal_automation_host_attach = FakeFn(attach)
        self.narwhal_automation_host_detach = FakeFn(lambda handle: self.detach_result)
        self.narwhal_automation_host_closed = FakeFn(lambda handle: self.closed_state)


class HostTests(unittest.TestCase):
    """The application half of A7: environment admission, the native attach and the one
    Python execution callback. Framing, readiness, replay and EOF are Rust's
    (native/automation_core/src/host_service.rs tests; native_pump_actual.rs in the real
    runtime), so they are not re-tested here."""
    mutation = None

    def setUp(self):
        self.package = "_host_test_" + uuid.uuid4().hex
        package = types.ModuleType(self.package)
        package.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules[self.package] = package
        self.host = load(ROOT / "narwhal3d/automation_host.py", self.package + ".automation_host", self.mutation)
        self.app = types.SimpleNamespace(model=types.SimpleNamespace(file=object()))
        self.state = types.ModuleType(self.package + ".state")
        self.state.app_state = self.app
        sys.modules[self.state.__name__] = self.state
        package.state = self.state
        self.library = FakePumpLibrary()
        assistant = types.ModuleType(self.package + ".ai_assistant")
        assistant._load_workflow_library = lambda: self.library
        sys.modules[assistant.__name__] = assistant
        self.bpy = types.SimpleNamespace(app=types.SimpleNamespace(version_string="5.2.2"),
                                         context=types.SimpleNamespace(window=object()))
        self.stack = contextlib.ExitStack()
        self.stack.enter_context(patch.dict(sys.modules, {"bpy": self.bpy}))
        self.stack.enter_context(patch.dict(os.environ, {}, clear=True))
        self.endpoint, self.peer = socket.socketpair()
        self.peer.settimeout(0.2)
        self.life_host, self.life_cli = socket.socketpair()
        self.life_cli.settimeout(0.2)
        self.addCleanup(self.clean)

    def clean(self):
        self.host.close()
        self.endpoint.close()
        self.peer.close()
        self.life_host.close()
        self.life_cli.close()
        self.stack.close()
        for name in list(sys.modules):
            if name == self.package or name.startswith(self.package + "."):
                del sys.modules[name]

    def attach(self, **changes):
        env = {
            "NARWHAL_AUTOMATION_OPT_IN": self.host.OPT_IN,
            "NARWHAL_AUTOMATION_FD": str(self.endpoint.detach()),
            "NARWHAL_AUTOMATION_LIFETIME_FD": str(self.life_host.detach()),
            "NARWHAL_AUTOMATION_SESSION": NONCE,
            "NARWHAL_AUTOMATION_ROOT": str(ROOT),
            "NARWHAL3D_VERSION": VERSION, "NARWHAL3D_UI_READY": "1",
        }
        env.update(changes)
        os.environ.update(env)
        return self.host.attach_inherited(self.app, VERSION)

    def execute(self, host, tool, arguments=b"{}", capacity=65536):
        import ctypes
        tool = tool.encode("ascii")
        out = ctypes.create_string_buffer(capacity)
        size = ctypes.c_size_t(0)
        status = host._execute(0, ctypes.cast(ctypes.c_char_p(tool), ctypes.c_void_p), len(tool),
                               ctypes.cast(ctypes.c_char_p(arguments), ctypes.c_void_p),
                               len(arguments), ctypes.cast(out, ctypes.c_void_p), capacity,
                               ctypes.pointer(size))
        return status, out.raw[:size.value]

    def test_native_attach_hands_rust_the_channel_and_no_timer(self):
        host = self.attach()
        self.assertEqual(len(self.library.attached), 1)
        _fd, _life, session, tools, _callback = self.library.attached[0]
        self.assertEqual(session, NONCE.encode())
        self.assertIn(b"narwhal.application_info", tools.split(b"\n"))
        self.assertNotIn("NARWHAL_AUTOMATION_SESSION", os.environ)
        # Python's own sockets closed at attach: the launcher end sees EOF only once Rust
        # (here: the fake, which closed its duplicates) lets go too.
        self.assertEqual(self.peer.recv(1), b"")
        self.assertFalse(host.closed)
        self.assertFalse(hasattr(self.host, "register_timer"))

    def test_execute_reads_application_info(self):
        host = self.attach()
        status, data = self.execute(host, "narwhal.application_info")
        self.assertEqual(status, 0, data)
        reply = json.loads(data)
        self.assertEqual(reply["application_version"], VERSION)
        self.assertEqual(reply["permissions"], {"read_only": True, "mutations": False})

    def test_execute_refuses_unknown_tool_with_static_code(self):
        host = self.attach()
        status, data = self.execute(host, "narwhal.execute")
        self.assertEqual(status, 1)
        self.assertIn(data.decode(), self.host.SAFE_ERRORS)

    def test_result_too_large_is_a_static_error(self):
        host = self.attach()
        self.assertEqual(self.execute(host, "narwhal.application_info", capacity=20),
                         (1, b"result_too_large"))

    def startup_check(self, exported):
        bridge = types.ModuleType(self.package + ".bridge")
        bridge._executable_module = lambda: types.SimpleNamespace(**{n: object() for n in exported})
        sys.modules[bridge.__name__] = bridge
        return self.host.require_native_host_service()

    def test_startup_refuses_runtime_without_host_service_by_name(self):
        self.assertTrue(self.startup_check(self.host.HOST_SERVICE_EXPORTS))
        with self.assertRaisesRegex(self.host.NativeHostServiceUnavailable,
                                    "does not export narwhal_host_core_service_unregister$"):
            self.startup_check(["narwhal_host_core_service_register"])
        with self.assertRaisesRegex(self.host.NativeHostServiceUnavailable,
                                    "narwhal_host_core_service_register, narwhal_host_core_service_unregister"):
            self.startup_check([])

    def test_read_runs_with_the_main_window_current(self):
        # The native pump ticks before a window is current; a reader that opens UI
        # (the modeling review) needs the window the retired bpy timer provided.
        window = types.SimpleNamespace(screen=object())
        overrides, seen = [], []

        @contextlib.contextmanager
        def temp_override(**kw):
            overrides.append(kw)
            self.bpy.context.window = kw["window"]
            try:
                yield
            finally:
                self.bpy.context.window = None
        self.bpy.context = types.SimpleNamespace(
            window=None, window_manager=types.SimpleNamespace(windows=[window]),
            temp_override=temp_override)
        host = self.attach()
        read = host._reader.read
        host._reader.read = lambda name, args: (seen.append(self.bpy.context.window), read(name, args))[1]
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 0)
        self.assertEqual(seen, [window])
        self.assertEqual(overrides, [dict(window=window, screen=window.screen)])
        # Already inside a window (a timer or handler): no second override.
        self.bpy.context.window = window
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 0)
        self.assertEqual(len(overrides), 1)

    def test_tiny_buffer_closes_instead_of_overrunning(self):
        host = self.attach()
        self.assertEqual(self.execute(host, "narwhal.application_info", capacity=8), (3, b""))

    def test_model_switch_revokes_before_reading(self):
        host = self.attach()
        old = self.app.model
        self.app.model = types.SimpleNamespace(file=object())
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 2)
        self.app.model = old
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 0)

    def test_file_identity_switch_revokes(self):
        host = self.attach()
        self.app.model.file = object()
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 2)

    def test_state_singleton_switch_revokes(self):
        host = self.attach()
        self.state.app_state = types.SimpleNamespace(model=self.app.model)
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 2)

    def test_worker_thread_execute_closes(self):
        host = self.attach()
        result = []
        thread = threading.Thread(target=lambda: result.append(
            self.execute(host, "narwhal.application_info")[0]))
        thread.start()
        thread.join(timeout=1)
        self.assertEqual(result, [3])

    def test_close_detaches_once_and_is_idempotent(self):
        host = self.attach()
        self.host.close()
        self.host.close()
        self.assertTrue(host.closed)
        self.assertEqual(len(self.library.narwhal_automation_host_detach.calls), 1)
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 2)
        self.assertIsNone(self.host.attach_inherited(self.app, VERSION))

    def test_busy_detach_keeps_the_handle(self):
        host = self.attach()
        self.library.detach_result = 5
        self.host.close()
        self.assertTrue(host._handle)            # Rust still owns state under a callback.
        self.assertEqual(self.execute(host, "narwhal.application_info")[0], 2)

    def test_missing_runtime_export_refuses_by_name(self):
        self.library = FakePumpLibrary(attach_result=-3)
        err = io.StringIO()
        with contextlib.redirect_stderr(err), self.assertRaisesRegex(ValueError, "^invalid_automation_launch$"):
            self.attach()
        self.assertIn("host_pump_unavailable", err.getvalue())
        self.assertEqual(self.peer.recv(1), b"")

    def test_unqualified_platform_refuses_by_name(self):
        err = io.StringIO()
        with patch.object(self.host.sys, "platform", "win32"), contextlib.redirect_stderr(err), \
                self.assertRaisesRegex(ValueError, "^invalid_automation_launch$"):
            self.attach()
        self.assertIn("automation_platform_not_qualified", err.getvalue())
        self.assertEqual(self.library.attached, [])

    def test_worker_cannot_attach_or_close(self):
        failures = []

        def worker():
            for action in (lambda: self.host.attach_inherited(self.app, VERSION), self.host.close):
                try:
                    action()
                except RuntimeError as exc:
                    failures.append(str(exc))
        thread = threading.Thread(target=worker)
        thread.start()
        thread.join(timeout=1)
        self.assertEqual(failures, ["main_thread_required"] * 2)

    def test_datagram_socket_refused(self):
        self.endpoint.close()
        self.peer.close()
        self.endpoint, self.peer = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
        with self.assertRaisesRegex(ValueError, "invalid_automation_launch"):
            self.attach()
        self.assertEqual(self.library.attached, [])

    def test_no_optin_no_socket(self):
        with patch.object(self.host.socket, "socket", side_effect=AssertionError("no socket")):
            self.assertIsNone(self.host.attach_inherited(self.app, VERSION))
        self.assertEqual(self.library.attached, [])

    def test_bad_origin_closes_capability(self):
        with self.assertRaisesRegex(ValueError, "^invalid_automation_launch$"):
            self.attach(NARWHAL_AUTOMATION_ROOT="/not-the-source-root")
        self.assertEqual(self.peer.recv(1), b"")
        self.assertEqual(self.library.attached, [])

    def test_not_the_real_singleton_is_refused(self):
        self.state.app_state = object()
        with self.assertRaisesRegex(ValueError, "invalid_automation_launch"):
            self.attach()
        self.assertEqual(self.peer.recv(1), b"")

    def test_wrong_version_or_nonce_refused(self):
        with self.assertRaisesRegex(ValueError, "invalid_automation_launch"):
            self.attach(NARWHAL3D_VERSION="0.1.0")
        self.assertEqual(self.peer.recv(1), b"")

    def test_nonce_refused(self):
        with self.assertRaisesRegex(ValueError, "invalid_automation_launch"):
            self.attach(NARWHAL_AUTOMATION_SESSION="private-payload")
        self.assertEqual(self.peer.recv(1), b"")


class Child:
    def __init__(self):
        self.returncode = None
        self.terminated = False
        self.killed = False

    def poll(self):
        return self.returncode

    def terminate(self):
        self.terminated = True
        self.returncode = -15

    def kill(self):
        self.killed = True
        self.returncode = -9

    def wait(self, timeout):
        if self.returncode is None:
            raise subprocess.TimeoutExpired("owned", timeout)
        return self.returncode


class CliTests(unittest.TestCase):
    mutation = None

    def setUp(self):
        self.name = "_cli_test_" + uuid.uuid4().hex
        self.cli = load(ROOT / "scripts/narwhal_mcp.py", self.name, self.mutation)
        self.addCleanup(lambda: sys.modules.pop(self.name, None))
        self.scratch = tempfile.TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)
        self.runtime = self.cli.Runtime(self.root, self.root / "blender", self.root / "server",
                                       self.root / "launch/bootstrap.py", "linux-x86_64", VERSION)

    def test_fixed_resolver_and_manifest(self):
        for name in ("runtime/linux-x86_64/bin/narwhal-automation", "tools/blender-patched/blender", "launch/bootstrap.py"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
            path.chmod(0o700)
        (self.root / "packaging").mkdir()
        (self.root / "packaging/release-manifest.json").write_text(json.dumps({"identity": {"version": VERSION}}))
        with patch.object(self.cli, "runtime_key", return_value="linux-x86_64"):
            runtime = self.cli.resolve_runtime(self.root, {"PATH": "/untrusted", "NARWHAL_AUTOMATION_SERVER": "/evil"})
        self.assertEqual(runtime.server, self.root / "runtime/linux-x86_64/bin/narwhal-automation")
        self.assertEqual(runtime.version, VERSION)
        self.assertEqual(self.cli.product_version(self.root, {"NARWHAL3D_VERSION": "1.2.3"}), "1.2.3")

    def test_source_version_not_legacy_and_invalid_version_refused(self):
        self.assertEqual(self.cli.product_version(self.root, {}), "source-unversioned")
        with self.assertRaises(self.cli.LaunchError):
            self.cli.product_version(self.root, {"NARWHAL3D_VERSION": "private\npayload"})
        with self.assertRaises(self.cli.LaunchError):
            self.cli.resolve_runtime(self.root, {})

    def test_environment_no_secrets_or_injection(self):
        env = self.cli.application_environment(self.runtime, self.root, 7, NONCE, {
            "DISPLAY": ":7", "HOME": "/home/example", "OPENAI_API_KEY": "secret",
            "PYTHONPATH": "/evil", "LD_PRELOAD": "/evil", "PATH": "/evil",
            "NARWHAL3D_WELCOME_REQUEST": "/evil", "NARWHAL_GEOMETRY_CORE": "/evil"})
        for key in ("OPENAI_API_KEY", "PYTHONPATH", "LD_PRELOAD", "NARWHAL3D_WELCOME_REQUEST", "NARWHAL_GEOMETRY_CORE"):
            self.assertNotIn(key, env)
        self.assertEqual(env["DISPLAY"], ":7")
        self.assertEqual(env["NARWHAL3D_VERSION"], VERSION)
        self.assertEqual(env["NARWHAL_AUTOMATION_ROOT"], str(self.root))
        self.assertEqual(env["NARWHAL3D_SETTINGS_FILE"], str(self.root / "preferences.json"))

    def test_private_data_environment_is_stable(self):
        private = self.root / "private"
        expected = {"NARWHAL3D_DATA_DIR": str(private / "data/narwhal3d"),
                    "XDG_DATA_HOME": str(private / "data"),
                    "XDG_CACHE_HOME": str(private / "cache")}
        for inherited in ({}, {key: "/existing-user-data" for key in expected}):
            inherited["HOME"] = "/existing-user-home"
            env = self.cli.application_environment(self.runtime, private, 7, NONCE, inherited)
            self.assertEqual({key: env.get(key) for key in expected}, expected)
            self.assertEqual(env["HOME"], "/existing-user-home")
            self.assertNotIn("/existing-user-data", env.values())

    def test_resolver_never_reads_existing_user_data(self):
        app_root = self.root / "install"
        for name in ("runtime/linux-x86_64/bin/narwhal-automation",
                     "tools/blender-patched/blender", "launch/bootstrap.py"):
            path = app_root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
            path.chmod(0o700)
        manifest = app_root / "packaging/release-manifest.json"
        manifest.parent.mkdir()
        manifest.write_text(json.dumps({"identity": {"version": VERSION}}))
        user_home = self.root / "existing-user"
        data = user_home / ".local/share/narwhal3d"
        (data / "autosave").mkdir(parents=True)
        (data / "recent.json").write_text('["private-existing-document.narwhal"]')
        (data / "autosave/private.narwhal").write_bytes(b"private recovery canary")
        inherited = {"HOME": str(user_home), "NARWHAL3D_DATA_DIR": str(data),
                     "XDG_DATA_HOME": str(data.parent), "XDG_CACHE_HOME": str(user_home / ".cache")}
        opened = []
        real_open = io.open

        def only_manifest(path, *args, **kwargs):
            self.assertEqual(Path(path), manifest, "resolver must only read the package manifest")
            opened.append(Path(path))
            return real_open(path, *args, **kwargs)

        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.object(self.cli, "runtime_key", return_value="linux-x86_64"))
            stack.enter_context(patch.dict(os.environ, inherited, clear=True))
            stack.enter_context(patch("builtins.open", side_effect=only_manifest))
            stack.enter_context(patch.object(io, "open", side_effect=only_manifest))
            stack.enter_context(patch.object(os, "open", side_effect=AssertionError("no raw file reads")))
            stack.enter_context(patch.object(os, "scandir", side_effect=AssertionError("no data enumeration")))
            runtime = self.cli.resolve_runtime(app_root)
        self.assertEqual(runtime.version, VERSION)
        self.assertEqual(opened, [manifest])

    def test_filtered_logs_never_echo_payloads(self):
        # Real compiled native helper subprocess, found through the same
        # production candidate search the launcher uses (repo-root runtime).
        # Skipped only when the helper has not been built; the cargo lane pins
        # the same boundary in native/automation_core/tests/mcp_static_logs_cli.rs
        # and the McpStaticLogs unit tests (including the 256-byte pending bound).
        safe = b"narwhal automation: initialization_failed"
        try:
            key = self.cli.runtime_key()
        except self.cli.LaunchError:
            self.skipTest("unsupported platform")
        repo_runtime = self.cli.Runtime(ROOT, ROOT / "app", ROOT / "server",
                                        ROOT / "bootstrap", key, VERSION)
        try:
            helper = self.cli._launch_policy_path(repo_runtime)
        except self.cli.LaunchError:
            self.skipTest("compiled launch-policy helper not built")
        # Issue fixture: private line, 10000-byte line, safe-line-plus-suffix,
        # then the safe line split after byte ten and repeated.
        payload = (b"API_KEY=private\n" + b"x" * 10000 + b"\n"
                   + safe + b" with private payload\n"
                   + safe[:10] + safe[10:] + b"\n"
                   + safe + b"\n")
        result = subprocess.run([str(helper), "mcp-static-logs"], input=payload,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, safe + b"\n")
        self.assertEqual(result.stderr, b"")

    def test_missing_launch_policy_refuses_by_name(self):
        with self.assertRaisesRegex(self.cli.LaunchError, "launch-policy helper missing"):
            self.cli._launch_policy_path(self.runtime)

    def test_linux_stderr_delivered_through_launch_policy(self):
        self.supervise_case("log-delivery")

    def test_linux_stderr_delivered_when_server_exits_immediately(self):
        self.supervise_case("log-delivery-exit")

    def test_windows_uses_loopback_not_socketpair_and_cygwin_refuses(self):
        with patch.object(self.cli.sys, "platform", "cygwin"), patch.object(self.cli.socket, "socketpair") as pair:
            with self.assertRaises(self.cli.LaunchError):
                self.cli.supervise(self.runtime, self.root, None, None, io.StringIO())
            pair.assert_not_called()
        with patch.object(self.cli.sys, "platform", "win32"), \
             patch.object(self.cli.socket, "socketpair") as pair, \
             patch.object(self.cli, "_supervise_windows", return_value=0) as win_sup:
            self.assertEqual(self.cli.supervise(self.runtime, self.root, None, None, io.StringIO()), 0)
            pair.assert_not_called()
            win_sup.assert_called_once()

    def test_consent_required(self):
        with contextlib.redirect_stderr(io.StringIO()), patch.object(self.cli, "resolve_runtime") as resolve:
            with self.assertRaises(SystemExit):
                self.cli.main([])
            resolve.assert_not_called()
        self.assertIn("external model/provider", self.cli.CONSENT)
        self.assertIn("not the visible app", self.cli.CONSENT)
        self.assertNotIn("losing unsaved work", self.cli.CONSENT)

    def test_reap_owned_kill_fallback(self):
        child = Child()
        child.terminate = Mock()  # A child which ignores SIGTERM.
        other = Child()
        self.cli.reap_owned([child])
        self.assertTrue(child.killed)
        self.assertFalse(other.terminated)
        self.assertFalse(other.killed)

    def test_unreapable_child_does_not_skip_other_child(self):
        stuck, other = Child(), Child()
        stuck.wait = Mock(side_effect=subprocess.TimeoutExpired("owned", 0))
        other.wait = Mock(return_value=-15)
        with self.assertRaisesRegex(self.cli.LaunchError, "bounded kill"):
            self.cli.reap_owned([stuck, other])
        self.assertTrue(stuck.killed)
        self.assertTrue(other.terminated)
        self.assertEqual(other.wait.call_count, 2)

    def test_startup_queue_is_bounded(self):
        with patch.object(self.cli, "MAX_PENDING", 8):
            self.supervise_case("overflow")

    def supervise_case(self, mode):
        stack = contextlib.ExitStack()
        self.addCleanup(stack.close)
        config = self.cli.PrivateConfig()
        self.addCleanup(lambda: self.cli.shutil.rmtree(config.path, ignore_errors=True))
        read_fd, write_fd = os.pipe()
        source = stack.enter_context(os.fdopen(read_fd, "rb", buffering=0))
        writer = stack.enter_context(os.fdopen(write_fd, "wb", buffering=0))
        output = stack.enter_context(tempfile.TemporaryFile())
        errors = io.StringIO()
        # On-disk test double for the native launch-policy helper, staged at the
        # production runtime location. It is a pure passthrough (no log policy):
        # it proves the launcher wires server stderr -> helper -> errors, while
        # test_filtered_logs_never_echo_payloads pins filtering against the real
        # compiled helper and Rust tests pin McpStaticLogs itself.
        helper_path = self.root / "runtime/linux-x86_64/bin/narwhal-automation-launch-policy"
        helper_path.parent.mkdir(parents=True, exist_ok=True)
        helper_path.write_text(
            "#!/usr/bin/env python3\n"
            "import sys\n"
            "if len(sys.argv) != 2 or sys.argv[1] != 'mcp-static-logs':\n"
            "    raise SystemExit(2)\n"
            "while True:\n"
            "    line = sys.stdin.buffer.readline()\n"
            "    if not line:\n"
            "        break\n"
            "    sys.stdout.buffer.write(line)\n"
            "    sys.stdout.buffer.flush()\n")
        helper_path.chmod(0o755)
        children = []
        received = bytearray()
        request = b'{"jsonrpc":"2.0","id":1,"method":"initialize"}\n'
        log_delivery_deadline = time.monotonic() + 5.0
        if mode == "eof":
            writer.close()
        else:
            writer.write(request)

        def popen(args, **kwargs):
            if len(args) >= 2 and args[1] == "mcp-static-logs":
                return REAL_POPEN(args, **kwargs)
            child = Child()
            child.args, child.kwargs = args, kwargs
            children.append(child)
            fd = kwargs["pass_fds"][0]
            endpoint = socket.socket(fileno=os.dup(fd))
            stack.callback(endpoint.close)
            log_read, log_write = os.pipe()
            log = stack.enter_context(os.fdopen(log_read, "rb", buffering=0))
            stack.callback(os.close, log_write)
            if len(children) == 1:
                self.assertEqual(kwargs["stdout"], subprocess.DEVNULL)
                self.assertEqual(kwargs["stderr"], subprocess.DEVNULL)
                self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)
                self.assertTrue(kwargs["start_new_session"])
                self.assertEqual(kwargs["env"]["NARWHAL3D_DATA_DIR"], str(config.path / "data/narwhal3d"))
                self.assertEqual(kwargs["env"]["XDG_DATA_HOME"], str(config.path / "data"))
                self.assertEqual(kwargs["env"]["XDG_CACHE_HOME"], str(config.path / "cache"))
                (config.path / "data/narwhal3d").mkdir(parents=True)
                (config.path / "data/narwhal3d/recent.json").write_text("[]")
                life_fd = kwargs["pass_fds"][1]
                self.assertEqual(kwargs["env"]["NARWHAL_AUTOMATION_LIFETIME_FD"], str(life_fd))
                lifetime = socket.socket(fileno=os.dup(life_fd))
                children[0].lifetime = lifetime
                stack.callback(lifetime.close)
                self.assertEqual(args, [str(self.runtime.app), "--factory-startup", "--disable-autoexec", "--python", str(self.runtime.bootstrap)])
                nonce = kwargs["env"]["NARWHAL_AUTOMATION_SESSION"]
                self.assertEqual(len(nonce), 32)
                if mode not in {"timeout", "eof", "app-death", "cancel", "disconnect", "overflow"}:
                    data = self.cli.READY_PREFIX + nonce.encode() + b"\n"
                    if mode == "bad-ready":
                        data = b"bad private payload\n"
                    endpoint.sendall(data)
                if mode == "disconnect":
                    endpoint.close()
                if mode == "app-death":
                    child.returncode = 9
                if mode == "cancel":
                    os.kill(os.getpid(), signal.SIGTERM)
            else:
                if mode == "spawn-fail":
                    children.pop()
                    raise OSError("secret must not be logged")
                child.stderr = log
                if mode in {"log-delivery", "log-delivery-exit"}:
                    os.write(log_write, b"narwhal automation: initialization_failed\n")
                if mode == "log-delivery-exit":
                    child.returncode = 0
                if mode == "ready-eof":
                    writer.close()
                elif mode == "ready-cancel":
                    os.kill(os.getpid(), signal.SIGTERM)
                elif mode == "revoke":
                    children[0].lifetime.close()
                in_read, in_write = os.pipe()
                child.stdin = os.fdopen(in_write, "wb", buffering=0)
                stack.callback(os.close, in_read)
                os.set_blocking(in_read, False)
                os.write(kwargs["stdout"].fileno(), b'{"jsonrpc":"2.0","id":1,"result":{}}\n')
                self.assertEqual(set(kwargs["env"]), {"NARWHAL_AUTOMATION_SESSION", "NARWHAL_AUTOMATION_FD"})
                self.assertEqual(kwargs["env"]["NARWHAL_AUTOMATION_SESSION"], children[0].kwargs["env"]["NARWHAL_AUTOMATION_SESSION"])

                def server_poll():
                    if child.returncode is None:
                        try:
                            received.extend(os.read(in_read, 4096))
                        except BlockingIOError:
                            pass
                        if received == request and mode == "success":
                            child.returncode = 0
                        if received == request and mode == "log-delivery":
                            delivered = "narwhal automation: initialization_failed" in errors.getvalue()
                            if delivered or time.monotonic() > log_delivery_deadline:
                                child.returncode = 0
                    return child.returncode
                child.poll = server_poll
            return child

        with patch.object(self.cli.subprocess, "Popen", side_effect=popen):
            if mode in {"bad-ready", "disconnect", "timeout", "app-death", "overflow"}:
                with self.assertRaises(self.cli.LaunchError):
                    self.cli.supervise(self.runtime, config, source, output, errors, 0.05)
            elif mode == "spawn-fail":
                with self.assertRaises(OSError):
                    self.cli.supervise(self.runtime, config, source, output, errors, 0.05)
            else:
                result = self.cli.supervise(self.runtime, config, source, output, errors, 0.2)
                self.assertEqual(result, 130 if mode in {"cancel", "ready-cancel"} else 0)
        config.__exit__()
        self.assertFalse(children[0].terminated)
        self.assertFalse(children[0].killed)
        self.assertEqual(config.path.exists(), mode != "app-death")
        if mode != "app-death":
            self.assertEqual((config.path / "data/narwhal3d/recent.json").read_text(), "[]")
        self.assertTrue(all(child.poll() is not None for child in children[1:]))
        self.assertTrue(os.get_blocking(source.fileno()))
        if mode in {"success", "log-delivery"}:
            self.assertEqual(len(children), 2)
            self.assertEqual(received, request)
            output.seek(0)
            self.assertEqual(output.read(), b'{"jsonrpc":"2.0","id":1,"result":{}}\n')
            if mode == "log-delivery":
                self.assertEqual(errors.getvalue(),
                                 "narwhal automation: initialization_failed\n")
        elif mode == "log-delivery-exit":
            # The server wrote its final allowed line and exited before the next
            # selector read: the exit-path drain must still deliver it.
            self.assertEqual(len(children), 2)
            self.assertEqual(errors.getvalue(),
                             "narwhal automation: initialization_failed\n")
        elif mode in {"ready-eof", "ready-cancel", "revoke"}:
            self.assertEqual(len(children), 2)
            self.assertTrue(children[1].terminated)
        else:
            self.assertEqual(len(children), 1)

    def test_child_environment_ignores_data_overrides(self):
        inherited = {"NARWHAL3D_DATA_DIR": "/existing-data", "XDG_DATA_HOME": "/existing-xdg-data",
                     "XDG_CACHE_HOME": "/existing-cache"}
        with patch.dict(os.environ, inherited):
            self.supervise_case("ready-eof")

    def test_ready_eof_preserves_app_and_config(self):
        self.supervise_case("ready-eof")

    def test_ready_signal_preserves_app_and_config(self):
        self.supervise_case("ready-cancel")

    def test_revocation_reaps_only_rust(self):
        self.supervise_case("revoke")

    def test_unused_config_is_removed(self):
        with self.cli.PrivateConfig() as config:
            path = config.path
        self.assertFalse(path.exists())

    def test_ambiguous_spawn_preserves_config(self):
        with self.cli.PrivateConfig() as config:
            config.launch_attempted = True
            path = config.path
        self.addCleanup(lambda: self.cli.shutil.rmtree(path, ignore_errors=True))
        self.assertTrue(path.exists())

    def test_child_descriptors_stdio_ready_and_reap(self):
        self.supervise_case("success")

    def test_startup_failure_and_eof_paths(self):
        for mode in ("eof", "timeout", "bad-ready", "disconnect", "app-death", "cancel", "spawn-fail"):
            with self.subTest(mode=mode):
                self.supervise_case(mode)


def mutation_checks():
    variants = (
        (HostTests, "test_model_switch_revokes_before_reading",
         ("if (self._closed or state.app_state is not self._app or self._app.model is not self._model",
          "if (self._closed or state.app_state is not self._app")),
        (HostTests, "test_unqualified_platform_refuses_by_name",
         ('if not sys.platform.startswith("linux"):', "if False:")),
        (HostTests, "test_missing_runtime_export_refuses_by_name",
         ('if handle <= 0:', "if handle == 0:")),
        (HostTests, "test_startup_refuses_runtime_without_host_service_by_name",
         ("if not hasattr(module, name)]", "if False]")),
        (HostTests, "test_read_runs_with_the_main_window_current",
         ("                with _main_window_context():\n                    result = self._reader.read(name, args)",
          "                result = self._reader.read(name, args)")),
        (HostTests, "test_tiny_buffer_closes_instead_of_overrunning",
         ("if len(data) > capacity:\n                return 3", "if False:\n                return 3")),
        (HostTests, "test_busy_detach_keeps_the_handle",
         ("self._detach_fn(self._handle) != 5", "True")),
        (HostTests, "test_bad_origin_closes_capability",
         ('values["NARWHAL_AUTOMATION_ROOT"] != str(_ROOT)', "False")),
        (CliTests, "test_startup_queue_is_bounded",
         ("len(pending) > MAX_PENDING", "len(pending) > MAX_PENDING + 100")),
        (CliTests, "test_ready_eof_preserves_app_and_config",
         ("# Deliberately exclude the GUI", "children.append(app)\n        # Deliberately exclude the GUI")),
        (CliTests, "test_ready_eof_preserves_app_and_config",
         ("elif self.app.poll() is None:\n            return",
          "elif self.app.poll() is None:\n            shutil.rmtree(self.path)\n            return")),
        (CliTests, "test_private_data_environment_is_stable",
         ('"NARWHAL3D_DATA_DIR": str(private_dir / "data/narwhal3d")',
          '"NARWHAL3D_DATA_DIR": environ.get("NARWHAL3D_DATA_DIR", str(private_dir / "data/narwhal3d"))')),
        (CliTests, "test_private_data_environment_is_stable",
         ('"XDG_DATA_HOME": str(private_dir / "data")',
          '"XDG_DATA_HOME": environ.get("XDG_DATA_HOME", str(private_dir / "data"))')),
        (CliTests, "test_private_data_environment_is_stable",
         ('"XDG_CACHE_HOME": str(private_dir / "cache")',
          '"XDG_CACHE_HOME": environ.get("XDG_CACHE_HOME", str(private_dir / "cache"))')),
        (CliTests, "test_resolver_never_reads_existing_user_data",
         ('env = os.environ if env is None else env',
          'env = os.environ if env is None else env\n    Path(env["NARWHAL3D_DATA_DIR"]).joinpath("recent.json").read_text()')),
        (CliTests, "test_missing_launch_policy_refuses_by_name",
         ('raise LaunchError("required native launch-policy helper missing; ask Main to package the automation runtime")',
          'return Path("narwhal-automation-launch-policy")')),
        (CliTests, "test_environment_no_secrets_or_injection",
         ('"LC_ALL", "LC_CTYPE", "TZ"', '"LC_ALL", "LC_CTYPE", "TZ", "OPENAI_API_KEY"')),
    )
    for base, test, replacement in variants:
        mutated = type("Mutated" + base.__name__, (base,), {"mutation": replacement})
        output = io.StringIO()
        result = unittest.TextTestRunner(stream=output).run(unittest.TestSuite([mutated(test)]))
        if not result.failures or result.errors:
            raise AssertionError("mutation must fail the behavioral assertion: " + test + "\n" + output.getvalue())
        print("RED confirmed: " + test)


if __name__ == "__main__":
    suite = unittest.TestSuite((unittest.defaultTestLoader.loadTestsFromTestCase(HostTests),
                                unittest.defaultTestLoader.loadTestsFromTestCase(CliTests)))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)
    mutation_checks()
    print("Host/CLI mutation variants rejected; working sources unchanged.")
