#!/usr/bin/env python3
"""OURS: trusted stdio launch of ONE new, visible, read-only MCP app (inherited AF_UNIX on Unix, authenticated loopback TCP on Windows).

Python only orchestrates processes/FDs and the normal Python bootstrap. All MCP
framing, tools and security remain in the Rust server. No incoming bytes choose
an executable, evaluate code, open a document, or authorize a mutation.
"""
from __future__ import annotations

import argparse
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
import hmac
import json
import math
import os
from pathlib import Path
import platform
import re
import secrets
import select
import selectors
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from typing import BinaryIO, TextIO

ROOT = Path(__file__).resolve().parents[1]
OPT_IN = "new-app-read-only-v1"
READY_PREFIX = b"narwhal-automation-ready-v1 "
AUTH_PREFIX = b"narwhal-automation-auth-v1 "
AUTH_OK_PREFIX = b"narwhal-automation-auth-ok-v1 "
MAX_AUTH_LINE = 128
MAX_PENDING = 65_536
CONSENT = (
    "Read-only consent: this launches a NEW visible Narwhal app. Its initial "
    "document names, selection and metadata may be forwarded by your MCP client "
    "to an external model/provider. No modeling commands are authorized. "
    "Disconnecting or revoking MCP closes read access, not the visible app. "
    "Local work remains open; close the app yourself when finished. Its private "
    "temporary configuration is retained while the app may still be running."
)
SAFE_LOGS = frozenset({
    "narwhal automation: document_changed_relaunch_session",
    "narwhal automation: read_session_closed_relaunch_session",
    "narwhal automation: initialization_timeout",
    "narwhal automation: initialization_failed",
})


class LaunchError(Exception):
    """Only launcher-authored static messages; never include exception contents."""


def is_windows() -> bool:
    return sys.platform == "win32"


def supported_platform():
    if is_windows():
        return
    if os.name != "posix" or sys.platform.startswith(("win", "cygwin", "msys")):
        raise LaunchError("unsupported application runtime platform")


def unix_only():
    if os.name != "posix" or sys.platform.startswith(("win", "cygwin", "msys")):
        raise LaunchError("Unix inherited-FD transport required; Windows is not supported")


def runtime_key():
    supported_platform()
    system = {"linux": "linux", "win32": "windows"}.get(sys.platform)
    machine = platform.machine().lower()
    arch = {"amd64": "x86_64", "aarch64": "arm64"}.get(machine, machine)
    if system is None or arch not in {"x86_64", "arm64"}:
        raise LaunchError("unsupported application runtime platform")
    return f"{system}-{arch}"


# Native launch planner: the bundled automation binary in `--mcp-launch-plan`
# mode owns fixed runtime resolution and application-environment planning
# (native/automation_core/src/mcp_launch_resolution.rs). This host launcher
# only bootstraps the planner from fixed packaged locations, sends one
# explicit JSON packet, validates the static reply, and executes the plan.
# Untrusted PATH and NARWHAL_AUTOMATION_SERVER never select executables.
# Static reply validation only: the checks below prove a reply's shape and
# values match this exact request (fixed paths, key, version, bridge/session
# values, allowlisted environment keys). They do NOT prove planner-binary
# provenance (no hash/signature/packaging identity is checked here), and a
# passing validation on one host is not runtime qualification on another
# platform (e.g. Windows loopback execution still needs a real Windows run).
_PLANNER_TIMEOUT = 10.0
_PLANNER_MAX_REPLY = 4_194_304
_PLANNER_ERRORS = frozenset({
    "required bundled executable missing; ask Main to package the automation runtime",
    "invalid package version manifest",
    "invalid product version",
    "normal application bootstrap missing",
    "unsupported application runtime platform",
    "Windows loopback bridge parameters required",
    "invalid launch plan request",
    "owned child did not exit after bounded kill",
})
_VERSION_RE = re.compile(r"[0-9A-Za-z][0-9A-Za-z._+\-]{0,127}")


def _valid_version(version) -> bool:
    return type(version) is str and _VERSION_RE.fullmatch(version) is not None


def _plain_path(text: str) -> Path:
    # Rust canonicalize on Windows returns verbatim (\\?\) paths; strip that
    # prefix (and its UNC form) so identity comparison is prefix-insensitive.
    path = Path(text)
    rendered = str(path)
    for prefix in ("\\\\?\\", "\\\\.\\"):
        if rendered.startswith(prefix):
            rest = rendered[len(prefix):]
            if rest.startswith("UNC\\"):
                rest = "\\\\" + rest[4:]
            return Path(rest)
    return path


def _planner_binary() -> Path:
    # Bootstrap self-location only: the planner re-derives and validates the
    # server location from the requested root, so this fixed lookup (the same
    # packaged runtime / staged artifacts locations the planner itself uses)
    # merely finds the trusted binary to ask. Build outputs under
    # native/automation_core/target are deliberately NOT a fallback; the
    # development gate stages its build into artifacts/automation first.
    key = runtime_key()
    server_name = "narwhal-automation.exe" if key.startswith("windows-") else "narwhal-automation"
    for candidate in (ROOT / "runtime" / key / "bin" / server_name,
                      ROOT / "artifacts/automation" / key / server_name):
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise LaunchError("required bundled executable missing; ask Main to package the automation runtime")


def _planner_rpc(request: dict) -> dict:
    planner = _planner_binary()
    try:
        result = subprocess.run([str(planner), "--mcp-launch-plan"],
                                input=json.dumps(request).encode("utf-8"),
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                timeout=_PLANNER_TIMEOUT, check=False)
    except TimeoutError:
        raise LaunchError("native launch planner timed out") from None
    except (OSError, subprocess.SubprocessError):
        raise LaunchError("native launch planner unavailable") from None
    if len(result.stdout) > _PLANNER_MAX_REPLY or result.stderr:
        raise LaunchError("native launch planner failed")
    try:
        reply = json.loads(result.stdout.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        raise LaunchError("native launch planner failed") from None
    if not isinstance(reply, dict):
        raise LaunchError("native launch planner failed")
    # The reply shape and the exit category must agree exactly; a mismatched
    # or extra-field reply is a planner failure, never plan data to execute.
    if reply.get("ok") is True:
        if result.returncode != 0 or set(reply) != {"ok", "value"} \
                or not isinstance(reply.get("value"), dict):
            raise LaunchError("native launch planner failed")
        return reply["value"]
    if reply.get("ok") is False:
        if result.returncode != 1 or set(reply) != {"ok", "error"}:
            raise LaunchError("native launch planner failed")
        if reply.get("error") in _PLANNER_ERRORS:
            raise LaunchError(reply["error"])
    raise LaunchError("native launch planner failed")


@dataclass(frozen=True)
class Runtime:
    root: Path
    app: Path
    server: Path
    bootstrap: Path
    key: str
    version: str


def product_version(root: Path, env: Mapping[str, str]) -> str:
    # AppRun exports this version. Direct installed CLI launches use its
    # manifest. The Rust planner owns the capped manifest read and the
    # version grammar; this wrapper only transports the explicit packet.
    plan = _planner_rpc({"op": "product_version", "root": str(root), "env": dict(env)})
    version = plan.get("version")
    if not _valid_version(version):
        raise LaunchError("native launch planner failed")
    return version


def resolve_runtime(root: Path = ROOT, env: Mapping[str, str] | None = None) -> Runtime:
    """Fixed installed/artifact locations only; no PATH or request override.

    Main's release builder owns staging the binary into one of these locations.
    /tmp build outputs are deliberately NOT a production fallback. The Rust
    planner owns candidate order and checks; this host only executes its plan.
    """
    env = os.environ if env is None else env
    key = runtime_key()
    plan = _planner_rpc({"op": "resolve_runtime", "root": str(root), "key": key,
                         "env": dict(env)})
    try:
        values = {name: plan[name] for name in ("root", "app", "server", "bootstrap", "key", "version")}
    except (KeyError, TypeError):
        raise LaunchError("native launch planner failed") from None
    if any(type(value) is not str for value in values.values()) or values["key"] != key:
        raise LaunchError("native launch planner failed")
    # Mismatched-reply guard: the executed paths must be exactly the fixed
    # locations under the resolved root identity (a symlinked root resolves
    # to the same identity on both sides), never planner-chosen paths.
    expected_root = Path(root).resolve()
    server_name = "narwhal-automation.exe" if key.startswith("windows-") else "narwhal-automation"
    server_candidates = (expected_root / "runtime" / key / "bin" / server_name,
                         expected_root / "artifacts/automation" / key / server_name)
    if key.startswith("windows-"):
        app_candidates = (expected_root / "tools/blender-patched/blender.exe",
                          expected_root / "tools/blender-5.2.2-windows-x64/blender.exe")
    else:
        app_candidates = (expected_root / "tools/blender-patched/blender",)
        if key == "linux-x86_64":
            app_candidates += (expected_root / "tools/blender-5.2.2-linux-x64/blender",)
    if _plain_path(values["root"]).resolve() != expected_root \
            or _plain_path(values["server"]) not in server_candidates \
            or _plain_path(values["app"]) not in app_candidates \
            or _plain_path(values["bootstrap"]) != expected_root / "launch/bootstrap.py" \
            or not _valid_version(values["version"]):
        raise LaunchError("native launch planner failed")
    return Runtime(_plain_path(values["root"]), _plain_path(values["app"]),
                   _plain_path(values["server"]), _plain_path(values["bootstrap"]),
                   values["key"], values["version"])


def application_environment(runtime: Runtime, private_dir: Path, fd: int | None, nonce: str,
                            environ: Mapping[str, str], *,
                            bridge_addr: str | None = None,
                            lifetime_addr: str | None = None,
                            token: str | None = None) -> dict[str, str]:
    # The Rust planner owns the sanitized environment: no inherited provider
    # tokens, PYTHONPATH, LD_PRELOAD, shell hooks, startup document/welcome
    # requests or executable overrides. Desktop display authority is necessary
    # for this private visible app, but is never passed to the Rust server.
    # This host only sends the explicit runtime/private/environ packet,
    # validates the ordered reply pairs, and executes the returned plan.
    plan = _planner_rpc({
        "op": "application_environment",
        "runtime": {"root": str(runtime.root), "app": str(runtime.app),
                    "server": str(runtime.server), "bootstrap": str(runtime.bootstrap),
                    "key": runtime.key, "version": runtime.version},
        "private_dir": str(private_dir),
        "fd": fd,
        "nonce": nonce,
        "environ": dict(environ),
        "bridge_addr": bridge_addr,
        "lifetime_addr": lifetime_addr,
        "token": token,
        "path_separator": os.pathsep,
    })
    pairs = plan.get("env")
    if not isinstance(pairs, list) or any(
            not isinstance(pair, list) or len(pair) != 2
            or type(pair[0]) is not str or type(pair[1]) is not str
            for pair in pairs):
        raise LaunchError("native launch planner failed")
    # Mismatched-reply guard: no duplicate or unallowlisted keys (an inherited
    # PYTHONPATH/provider secret can never ride in), and every fixed private
    # path, session and bridge value must equal the explicit request values.
    planned = dict(pairs)
    windows = runtime.key.startswith("windows-")
    keep = ({"SYSTEMROOT", "WINDIR", "COMSPEC", "USERPROFILE", "LOCALAPPDATA",
             "APPDATA", "TEMP", "TMP", "NUMBER_OF_PROCESSORS",
             "PROCESSOR_ARCHITECTURE", "PATHEXT"} if windows else
            {"HOME", "USER", "LOGNAME", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY",
             "XDG_RUNTIME_DIR", "LANG", "LC_ALL", "LC_CTYPE", "TZ"})
    allowed = keep | {
        "PATH", "PYTHONNOUSERSITE", "PYTHONDONTWRITEBYTECODE", "BLENDER_USER_CONFIG",
        "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "NARWHAL3D_DATA_DIR",
        "NARWHAL3D_SETTINGS_FILE", "NARWHAL3D_LOG_DIR", "NARWHAL3D_VERSION",
        "NARWHAL3D_DEFER_FIRST_PRESENT", "NARWHAL3D_STATUSBAR_HEIGHT",
        "NARWHAL_AUTOMATION_OPT_IN", "NARWHAL_AUTOMATION_ROOT",
        "NARWHAL_AUTOMATION_SESSION", "NARWHAL_DOCUMENT_CORE",
        "NARWHAL_PURE_CORE", "NARWHAL_SELECTION_CORE", "NARWHAL_CDR_CORE",
        "NARWHAL_GEOMETRY_CORE", "NARWHAL_PLATFORM_CORE",
    }
    if windows:
        allowed |= {"NARWHAL_AUTOMATION_ADDR", "NARWHAL_AUTOMATION_LIFETIME_ADDR",
                    "NARWHAL_AUTOMATION_TOKEN"}
    else:
        allowed.add("NARWHAL_AUTOMATION_FD")
        if runtime.key.startswith("linux-"):
            allowed.add("LD_LIBRARY_PATH")
    bin_dir = str(runtime.root / "runtime" / runtime.key / "bin")
    expected = {
        "BLENDER_USER_CONFIG": str(private_dir / "blender"),
        "XDG_CONFIG_HOME": str(private_dir / "config"),
        "XDG_DATA_HOME": str(private_dir / "data"),
        "XDG_CACHE_HOME": str(private_dir / "cache"),
        "NARWHAL3D_DATA_DIR": str(private_dir / "data/narwhal3d"),
        "NARWHAL3D_SETTINGS_FILE": str(private_dir / "preferences.json"),
        "NARWHAL3D_LOG_DIR": str(private_dir / "logs"),
        "NARWHAL3D_VERSION": runtime.version,
        "NARWHAL_AUTOMATION_OPT_IN": OPT_IN,
        "NARWHAL_AUTOMATION_ROOT": str(runtime.root),
        "NARWHAL_AUTOMATION_SESSION": nonce,
    }
    if windows:
        expected.update({
            "NARWHAL_AUTOMATION_ADDR": bridge_addr,
            "NARWHAL_AUTOMATION_LIFETIME_ADDR": lifetime_addr,
            "NARWHAL_AUTOMATION_TOKEN": token,
        })
    else:
        expected["NARWHAL_AUTOMATION_FD"] = None if fd is None else str(fd)
    if len(planned) != len(pairs) \
            or any(not name or "=" in name or "\x00" in name or "\x00" in value
                   for name, value in pairs) \
            or any(name not in allowed for name in planned) \
            or any(value is None or planned.get(name) != value
                   for name, value in expected.items()) \
            or not planned.get("PATH", "").startswith(bin_dir + os.pathsep):
        raise LaunchError("native launch planner failed")
    return dict(pairs)


class LogFilter:
    """Bounded line assembly; emit ONLY exact static status lines, once each."""
    def __init__(self, output: TextIO):
        self.output = output
        self.pending = bytearray()
        self.dropping = False
        self.seen: set[str] = set()

    def feed(self, chunk: bytes):
        for byte in chunk:
            if byte == 10:
                if not self.dropping:
                    text = self.pending.decode("ascii", errors="replace")
                    if text in SAFE_LOGS and text not in self.seen:
                        self.seen.add(text)
                        print(text, file=self.output, flush=True)
                self.pending.clear()
                self.dropping = False
            elif not self.dropping:
                if len(self.pending) < 256:
                    self.pending.append(byte)
                else:
                    self.pending.clear()
                    self.dropping = True


def reap_owned(children: Sequence[subprocess.Popen[bytes]]):
    """Signal only Popen handles created here; Rust owns phase/escalation state."""
    req: dict = {"op": "reap_owned", "phase": "init",
                 "alive": [child.poll() is None for child in children],
                 "now_ns": time.monotonic_ns()}
    for _ in range(3 * len(children) + 2):
        step = _planner_rpc(req)
        action, state = step.get("action"), step.get("state")
        if action == "done" and set(step) == {"action"}:
            return
        if not isinstance(state, dict):
            raise LaunchError("native launch planner failed")
        if action == "terminate_batch":
            indices = step.get("indices")
            if not isinstance(indices, list) or any(
                    type(i) is not int or not (0 <= i < len(children)) for i in indices):
                raise LaunchError("native launch planner failed")
            for idx in indices:
                try:
                    children[idx].terminate()
                except ProcessLookupError:
                    pass
            req = {"op": "reap_owned", "phase": "step", "state": state, "now_ns": time.monotonic_ns()}
        elif action == "wait":
            idx, timeout = step.get("index"), step.get("timeout")
            if type(idx) is not int or not (0 <= idx < len(children)) \
                    or type(timeout) not in (int, float) \
                    or not (math.isfinite(timeout) and 0 <= timeout <= 2.0):
                raise LaunchError("native launch planner failed")
            try:
                children[idx].wait(timeout=timeout)
                outcome = "exited"
            except subprocess.TimeoutExpired:
                outcome = "timeout"
            req = {"op": "reap_owned", "phase": "step", "state": state,
                   "outcome": outcome, "now_ns": time.monotonic_ns()}
        elif action == "kill":
            idx = step.get("index")
            if type(idx) is not int or not (0 <= idx < len(children)):
                raise LaunchError("native launch planner failed")
            try:
                children[idx].kill()
            except ProcessLookupError:
                pass
            req = {"op": "reap_owned", "phase": "step", "state": state, "now_ns": time.monotonic_ns()}
        else:
            raise LaunchError("native launch planner failed")
    raise LaunchError("native launch planner failed")


class PrivateConfig:
    """Retain configuration if the app might live; Rust owns retention decision state."""
    def __init__(self):
        self.path = Path(tempfile.mkdtemp(prefix="narwhal-mcp-"))
        self.app = None
        self.launch_attempted = False

    def __enter__(self):
        return self

    def __exit__(self, *_exception):
        app_state = ("absent" if self.app is None else
                     "running" if self.app.poll() is None else "exited")
        expected_action = (
            ("retain_ambiguous_spawn" if self.launch_attempted else "delete_unused")
            if app_state == "absent" else
            "retain_live_app" if app_state == "running" else "wait_and_delete_exited_app"
        )
        plan = _planner_rpc({
            "op": "private_config_retention",
            "launch_attempted": bool(self.launch_attempted),
            "app_state": app_state,
        })
        if (set(plan) != {"action", "retain", "wait_app", "delete_dir", "signal_app"}
                or plan.get("action") != expected_action
                or any(type(plan[k]) is not bool for k in ("retain", "wait_app", "delete_dir"))
                or plan["signal_app"] is not False
                or plan["retain"] == plan["delete_dir"]
                or (plan["wait_app"] and plan["retain"])):
            raise LaunchError("native launch planner failed")
        if plan["wait_app"] and self.app is not None:
            self.app.wait(timeout=0)
        if plan["delete_dir"]:
            shutil.rmtree(self.path)


def _bind_loopback_listener() -> tuple[socket.socket, str]:
    """OURS: Bind a single-peer private loopback TCP listener strictly on 127.0.0.1:0."""
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        host, port = listener.getsockname()
        if host != "127.0.0.1" or port == 0:
            raise LaunchError("non-loopback bind refused")
        listener.setblocking(False)
        return listener, f"{host}:{port}"
    except Exception:
        listener.close()
        raise


def _accept_authenticated_peer(listener: socket.socket, token: str, deadline: float,
                               app: subprocess.Popen[bytes] | None = None,
                               check_abort=None,
                               peer_proc: subprocess.Popen[bytes] | None = None) -> socket.socket | None:
    """OURS: Accept ONE loopback peer with constant-time bearer token auth and close listener.

    Returns None if `check_abort()` signals an early client EOF/SIGINT cancel.
    Enforces the single absolute `deadline` across accept, every read, and ack send.
    """
    conn = None
    try:
        while True:
            if check_abort is not None and check_abort():
                return None
            if app is not None and app.poll() is not None:
                raise LaunchError("private application exited; read session closed")
            if peer_proc is not None and peer_proc.poll() is not None:
                raise LaunchError("bridge authentication failed")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise LaunchError("application readiness timed out; check Main's bootstrap hook and UI readiness")
            ready, _, _ = select.select([listener], [], [], min(0.05, remaining))
            if not ready:
                continue
            conn, peer = listener.accept()
            break
        listener.close()
        if peer[0] != "127.0.0.1":
            raise LaunchError("non-loopback peer refused")
        try:
            conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        except OSError:
            pass
        line = bytearray()
        while True:
            if check_abort is not None and check_abort():
                return None
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise LaunchError("bridge authentication failed")
            conn.settimeout(min(0.05, remaining))
            try:
                byte = conn.recv(1)
            except TimeoutError:
                continue
            if not byte:
                raise LaunchError("bridge authentication failed")
            if byte == b"\n":
                break
            if len(line) >= MAX_AUTH_LINE:
                raise LaunchError("bridge authentication failed")
            line.extend(byte)
        expected = AUTH_PREFIX + token.encode("ascii")
        if not hmac.compare_digest(bytes(line), expected):
            raise LaunchError("bridge authentication failed")
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise LaunchError("bridge authentication failed")
        conn.settimeout(remaining)
        conn.sendall(AUTH_OK_PREFIX + token.encode("ascii") + b"\n")
        conn.setblocking(False)
        result = conn
        conn = None
        return result
    except LaunchError:
        raise
    except OSError:
        raise LaunchError("bridge authentication failed") from None
    finally:
        listener.close()
        if conn is not None:
            conn.close()


def _supervise_windows(runtime: Runtime, config: PrivateConfig, input_stream: BinaryIO,
                       output_stream: BinaryIO, errors: TextIO,
                       startup_timeout: float = 60.0, *, modeling: bool = False) -> int:
    """OURS: Windows loopback TCP byte relay + process lifecycle supervision.

    Preserves the one-new-app-per-launch model, read-only default policy,
    PrivateConfig retention, and immediate teardown on disconnect/revocation.
    """
    if not is_windows():
        raise LaunchError("Windows loopback transport requires win32")
    children: list[subprocess.Popen[bytes]] = []
    bridge_listener = life_listener = server_listener = None
    app_conn = life_conn = server_conn = None
    server = None
    stderr_thread = None
    old_sigint = None
    cancelled = False
    stop_event = threading.Event()
    buf_cond = threading.Condition()
    pending_stdin = bytearray()
    stdin_eof = False
    stdin_overflow = False
    stdin_write_failed = False

    def cancel(_signum, _frame):
        nonlocal cancelled
        cancelled = True
        stop_event.set()
        with buf_cond:
            buf_cond.notify_all()

    def abort_code() -> int | None:
        if cancelled:
            return 130
        with buf_cond:
            if stdin_overflow:
                raise LaunchError("client input exceeded bounded startup/relay queue")
            if stdin_eof and not pending_stdin:
                return 0
        return None

    def read_client_input():
        nonlocal stdin_eof, stdin_overflow
        read_fn = getattr(input_stream, "read1", None) or getattr(input_stream, "read", None)
        try:
            while not stop_event.is_set():
                chunk = read_fn(4096) if read_fn is not None else b""
                with buf_cond:
                    if not chunk:
                        stdin_eof = True
                        buf_cond.notify_all()
                        return
                    if len(pending_stdin) + len(chunk) > MAX_PENDING:
                        stdin_overflow = True
                        stop_event.set()
                        buf_cond.notify_all()
                        return
                    pending_stdin.extend(chunk)
                    buf_cond.notify_all()
        except OSError:
            with buf_cond:
                stdin_eof = True
                buf_cond.notify_all()

    def write_server_stdin(pipe: BinaryIO):
        nonlocal stdin_write_failed
        try:
            while True:
                with buf_cond:
                    while not pending_stdin and not stdin_eof and not stop_event.is_set():
                        buf_cond.wait(timeout=0.05)
                    if stop_event.is_set():
                        return
                    if pending_stdin:
                        chunk = bytes(pending_stdin[:4096])
                        del pending_stdin[:len(chunk)]
                        buf_cond.notify_all()
                    elif stdin_eof:
                        return
                    else:
                        continue
                pipe.write(chunk)
                pipe.flush()
        except OSError:
            stdin_write_failed = True
        finally:
            try:
                pipe.close()
            except OSError:
                pass

    def drain_stderr(pipe: BinaryIO):
        filt = LogFilter(errors)
        try:
            while True:
                chunk = pipe.read(4096)
                if not chunk:
                    return
                filt.feed(chunk)
        except OSError:
            return

    try:
        old_sigint = signal.signal(signal.SIGINT, cancel)
        nonce = secrets.token_hex(16)
        app_token = secrets.token_hex(32)
        bridge_listener, bridge_addr = _bind_loopback_listener()
        life_listener, life_addr = _bind_loopback_listener()
        env = application_environment(
            runtime, config.path, None, nonce, os.environ,
            bridge_addr=bridge_addr, lifetime_addr=life_addr, token=app_token,
        )
        if modeling:
            env["NARWHAL_AUTOMATION_OPT_IN"] = "new-app-reviewed-modeling-v1"
        creationflags = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
        config.launch_attempted = True
        app = config.app = subprocess.Popen(
            [str(runtime.app), "--factory-startup", "--disable-autoexec", "--python", str(runtime.bootstrap)],
            cwd=runtime.root, env=env,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            close_fds=True, creationflags=creationflags,
        )
        reader_thread = threading.Thread(target=read_client_input, daemon=True)
        reader_thread.start()
        deadline = time.monotonic() + startup_timeout
        app_conn = _accept_authenticated_peer(
            bridge_listener, app_token, deadline, app,
            check_abort=lambda: abort_code() is not None,
        )
        bridge_listener = None
        if app_conn is None:
            return abort_code() or 0
        life_conn = _accept_authenticated_peer(
            life_listener, app_token, deadline, app,
            check_abort=lambda: abort_code() is not None,
        )
        life_listener = None
        if life_conn is None:
            return abort_code() or 0
        expected = READY_PREFIX + nonce.encode("ascii") + b"\n"
        ready_buf = bytearray()
        while bytes(ready_buf) != expected:
            code = abort_code()
            if code is not None:
                return code
            if app.poll() is not None:
                raise LaunchError("private application exited; read session closed")
            if time.monotonic() >= deadline:
                raise LaunchError("application readiness timed out; check Main's bootstrap hook and UI readiness")
            readable, _, _ = select.select([app_conn, life_conn], [], [], 0.05)
            if life_conn in readable:
                if life_conn.recv(1):
                    raise LaunchError("invalid host lifetime signal")
                print("narwhal automation: read_session_closed_relaunch_session",
                      file=errors, flush=True)
                return 0
            if app_conn in readable:
                chunk = app_conn.recv(len(expected) + 1 - len(ready_buf))
                if not chunk:
                    raise LaunchError("application host disconnected before readiness")
                ready_buf.extend(chunk)
                if not expected.startswith(ready_buf):
                    raise LaunchError("invalid application readiness handshake")
        server_token = secrets.token_hex(32)
        server_listener, server_addr = _bind_loopback_listener()
        server_env = {
            "NARWHAL_AUTOMATION_ADDR": server_addr,
            "NARWHAL_AUTOMATION_TOKEN": server_token,
            "NARWHAL_AUTOMATION_SESSION": nonce,
            **({"SYSTEMROOT": os.environ["SYSTEMROOT"]} if "SYSTEMROOT" in os.environ else {}),
            **({"NARWHAL_AUTOMATION_MODELING": "reviewed-v1"} if modeling else {}),
        }
        server = subprocess.Popen(
            [str(runtime.server)], cwd=runtime.root, env=server_env,
            stdin=subprocess.PIPE, stdout=output_stream, stderr=subprocess.PIPE,
            close_fds=True, creationflags=creationflags,
        )
        children.append(server)
        assert server.stdin is not None and server.stderr is not None
        stderr_thread = threading.Thread(target=drain_stderr, args=(server.stderr,), daemon=True)
        stderr_thread.start()
        server_conn = _accept_authenticated_peer(
            server_listener, server_token, time.monotonic() + 5.0, app,
            check_abort=lambda: abort_code() is not None,
            peer_proc=server,
        )
        server_listener = None
        if server_conn is None:
            return abort_code() or 0
        writer_thread = threading.Thread(target=write_server_stdin, args=(server.stdin,), daemon=True)
        writer_thread.start()
        to_app = bytearray()
        to_server = bytearray()
        while True:
            code = abort_code()
            if code is not None:
                return code
            if app.poll() is not None:
                raise LaunchError("private application exited; read session closed")
            if server.poll() is not None:
                return server.returncode
            if stdin_write_failed:
                return server.poll() if server.poll() is not None else 0
            rlist = [life_conn]
            if len(to_server) < MAX_PENDING:
                rlist.append(app_conn)
            if len(to_app) < MAX_PENDING:
                rlist.append(server_conn)
            wlist = []
            if to_app:
                wlist.append(app_conn)
            if to_server:
                wlist.append(server_conn)
            readable, writable, _ = select.select(rlist, wlist, [], 0.05)
            if life_conn in readable:
                if life_conn.recv(1):
                    raise LaunchError("invalid host lifetime signal")
                print("narwhal automation: read_session_closed_relaunch_session",
                      file=errors, flush=True)
                return 0
            if app_conn in readable:
                try:
                    chunk = app_conn.recv(min(4096, MAX_PENDING - len(to_server)))
                except (BlockingIOError, InterruptedError):
                    chunk = None
                except OSError:
                    chunk = b""
                if chunk == b"":
                    return 0
                if chunk:
                    to_server.extend(chunk)
            if server_conn in readable:
                try:
                    chunk = server_conn.recv(min(4096, MAX_PENDING - len(to_app)))
                except (BlockingIOError, InterruptedError):
                    chunk = None
                except OSError:
                    chunk = b""
                if chunk == b"":
                    return server.poll() if server.poll() is not None else 0
                if chunk:
                    to_app.extend(chunk)
            if app_conn in writable and to_app:
                try:
                    sent = app_conn.send(to_app[:4096])
                except (BlockingIOError, InterruptedError):
                    sent = None
                except OSError:
                    return 0
                if sent == 0:
                    return 0
                if sent:
                    del to_app[:sent]
            if server_conn in writable and to_server:
                try:
                    sent = server_conn.send(to_server[:4096])
                except (BlockingIOError, InterruptedError):
                    sent = None
                except OSError:
                    return 0
                if sent == 0:
                    return 0
                if sent:
                    del to_server[:sent]
    finally:
        stop_event.set()
        with buf_cond:
            buf_cond.notify_all()
        for sock in (bridge_listener, life_listener, server_listener, app_conn, life_conn, server_conn):
            if sock is not None:
                try:
                    sock.close()
                except OSError:
                    pass
        if server is not None and server.stdin is not None:
            try:
                server.stdin.close()
            except OSError:
                pass
        try:
            reap_owned(children)
        finally:
            if stderr_thread is not None:
                stderr_thread.join(timeout=1.0)
            if server is not None and server.stderr is not None:
                try:
                    server.stderr.close()
                except OSError:
                    pass
            if old_sigint is not None:
                signal.signal(signal.SIGINT, old_sigint)


def supervise(runtime: Runtime, config: PrivateConfig, input_stream: BinaryIO,
              output_stream: BinaryIO, errors: TextIO, startup_timeout: float = 60.0, *, modeling=False):
    """Byte relay + process lifecycle only, not a Python implementation of MCP.

    Rust inherits client stdout directly. App stdout/stderr are DEVNULL, safe
    after this launcher exits. At most 64 KiB of input is queued during boot.
    The close-only lifetime socket observes revocation without retaining a copy
    of Rust's bridge endpoint (which would hide cancellation/EOF from the host).
    """
    if is_windows():
        return _supervise_windows(runtime, config, input_stream, output_stream, errors,
                                  startup_timeout, modeling=modeling)
    unix_only()  # Must precede socketpair and ALL child launches.
    children = []
    streams = []
    app_end = server_end = None
    life_app = life_parent = None
    old_signals = {}
    cancelled = False
    input_fd = input_stream.fileno()
    was_blocking = os.get_blocking(input_fd)

    def cancel(_signum, _frame):
        nonlocal cancelled
        cancelled = True

    try:
        for signum in (signal.SIGINT, signal.SIGTERM):
            old_signals[signum] = signal.signal(signum, cancel)
        os.set_blocking(input_fd, False)
        nonce = secrets.token_hex(16)
        app_end, server_end = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        server_end.setblocking(False)
        life_parent, life_app = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        life_parent.setblocking(False)
        env = application_environment(runtime, config.path, app_end.fileno(), nonce, os.environ)
        env["NARWHAL_AUTOMATION_LIFETIME_FD"] = str(life_app.fileno())
        if modeling:
            env['NARWHAL_AUTOMATION_OPT_IN'] = 'new-app-reviewed-modeling-v1'
        config.launch_attempted = True
        app = config.app = subprocess.Popen(
            [str(runtime.app), "--factory-startup", "--disable-autoexec", "--python", str(runtime.bootstrap)],
            cwd=runtime.root, env=env,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            pass_fds=(app_end.fileno(), life_app.fileno()), close_fds=True, start_new_session=True,
        )
        # Deliberately exclude the GUI from the terminate/kill list, even before
        # READY: a presentation watchdog or delayed prelude can make that ambiguous.
        life_app.close()
        life_app = None
        app_end.close()
        app_end = None
        expected = READY_PREFIX + nonce.encode("ascii") + b"\n"
        ready = bytearray()
        pending = bytearray()
        server = None
        server_input_fd = -1
        deadline = time.monotonic() + startup_timeout
        filters = {}
        with selectors.SelectSelector() as poll:
            poll.register(input_fd, selectors.EVENT_READ, "input")
            poll.register(server_end, selectors.EVENT_READ, "ready")
            poll.register(life_parent, selectors.EVENT_READ, "lifetime")
            writing = False
            while True:
                if cancelled:
                    return 130
                if app.poll() is not None:
                    raise LaunchError("private application exited; read session closed")
                if server is not None and server.poll() is not None:
                    return server.returncode
                if server is None and time.monotonic() >= deadline:
                    raise LaunchError("application readiness timed out; check Main's bootstrap hook and UI readiness")
                for key, _events in poll.select(0.05):
                    if key.data == "input":
                        try:
                            data = os.read(input_fd, min(4096, MAX_PENDING + 1 - len(pending)))
                        except BlockingIOError:
                            continue
                        if not data:
                            return 0  # EOF also works during boot and a pending read.
                        pending.extend(data)
                        if len(pending) > MAX_PENDING:
                            raise LaunchError("client input exceeded bounded startup/relay queue")
                    elif key.data == "ready":
                        assert server_end is not None
                        chunk = server_end.recv(len(expected) + 1 - len(ready))
                        if not chunk:
                            raise LaunchError("application host disconnected before readiness")
                        ready.extend(chunk)
                        if not expected.startswith(ready):
                            raise LaunchError("invalid application readiness handshake")
                        if bytes(ready) == expected:
                            poll.unregister(server_end)
                            server = subprocess.Popen(
                                [str(runtime.server)], cwd=runtime.root,
                                env={"NARWHAL_AUTOMATION_FD": str(server_end.fileno()),
                                     "NARWHAL_AUTOMATION_SESSION": nonce,
                                     **({'NARWHAL_AUTOMATION_MODELING': 'reviewed-v1'} if modeling else {})},
                                stdin=subprocess.PIPE, stdout=output_stream, stderr=subprocess.PIPE,
                                pass_fds=(server_end.fileno(),), close_fds=True, start_new_session=True,
                            )
                            children.append(server)
                            assert server.stdin is not None and server.stderr is not None
                            server_input_fd = server.stdin.fileno()
                            streams.extend((server.stdin, server.stderr))
                            os.set_blocking(server.stdin.fileno(), False)
                            os.set_blocking(server.stderr.fileno(), False)
                            filters[server.stderr.fileno()] = LogFilter(errors)
                            poll.register(server.stderr, selectors.EVENT_READ, "log")
                            server_end.close()
                            server_end = None
                    elif key.data == "lifetime":
                        if life_parent.recv(1):
                            raise LaunchError("invalid host lifetime signal")
                        print("narwhal automation: read_session_closed_relaunch_session",
                              file=errors, flush=True)
                        return 0
                    elif key.data == "log":
                        chunk = os.read(key.fd, 4096)
                        if not chunk:
                            poll.unregister(key.fileobj)
                        else:
                            filters[key.fd].feed(chunk)
                    elif key.data == "write":
                        try:
                            sent = os.write(key.fd, pending[:4096])
                            del pending[:sent]
                        except BlockingIOError:
                            pass
                if server is not None:
                    if pending and not writing:
                        poll.register(server_input_fd, selectors.EVENT_WRITE, "write")
                        writing = True
                    elif not pending and writing:
                        poll.unregister(server_input_fd)
                        writing = False
    finally:
        if life_app is not None:
            life_app.close()
        if life_parent is not None:
            life_parent.close()
        if app_end is not None:
            app_end.close()
        if server_end is not None:
            server_end.close()
        for stream in streams:
            stream.close()
        try:
            reap_owned(children)
        finally:
            os.set_blocking(input_fd, was_blocking)
            for signum, handler in old_signals.items():
                signal.signal(signum, handler)


def _timeout(value: str) -> float:
    try:
        result = float(value)
        if 1 <= result <= 120:
            return result
    except ValueError:
        pass
    raise argparse.ArgumentTypeError("startup timeout must be 1..120 seconds")


def main(argv: Sequence[str] | None = None):
    parser = argparse.ArgumentParser(description=CONSENT)
    authority = parser.add_mutually_exclusive_group(required=True)
    authority.add_argument("--read-only", action="store_true",
                        help="explicit consent to the read-only disclosure and private app lifetime above")
    authority.add_argument('--modeling', action='store_true',
                        help='Additionally expose exact-CAD batches; every batch requires local GUI review. No shell, scripts or file writes.')
    parser.add_argument("--startup-timeout", type=_timeout, default=60.0,
                        help="app readiness deadline, 1..120 seconds (default: 60)")
    args = parser.parse_args(argv)
    try:
        supported_platform()
        runtime = resolve_runtime()
        print(CONSENT, file=sys.stderr, flush=True)
        with PrivateConfig() as config:
            return supervise(runtime, config, sys.stdin.buffer, sys.stdout.buffer,
                             sys.stderr, args.startup_timeout, modeling=args.modeling)
    except LaunchError as exc:
        print("narwhal automation: " + str(exc), file=sys.stderr, flush=True)
        return 1
    except (OSError, subprocess.SubprocessError, ValueError):
        print("narwhal automation: launch/transport failed (details suppressed)", file=sys.stderr, flush=True)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
