#!/usr/bin/env python3
"""OURS: trusted stdio launch of ONE new, visible, read-only MCP app (inherited AF_UNIX on Unix, authenticated loopback TCP on Windows).

Python only orchestrates processes/FDs and the normal Python bootstrap. All MCP
framing, tools and security remain in the Rust server. No incoming bytes choose
an executable, evaluate code, open a document, or authorize a mutation.
"""
from __future__ import annotations

import argparse
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
import hmac
import json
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
    system = {"linux": "linux", "darwin": "macos", "win32": "windows"}.get(sys.platform)
    machine = platform.machine().lower()
    arch = {"amd64": "x86_64", "aarch64": "arm64"}.get(machine, machine)
    if system is None or arch not in {"x86_64", "arm64"}:
        raise LaunchError("unsupported application runtime platform")
    return f"{system}-{arch}"


def _executable(candidates: Iterable[Path]) -> Path:
    for path in candidates:
        if path.is_file() and os.access(path, os.X_OK):
            return path
    raise LaunchError("required bundled executable missing; ask Main to package the automation runtime")


@dataclass(frozen=True)
class Runtime:
    root: Path
    app: Path
    server: Path
    bootstrap: Path
    key: str
    version: str


def product_version(root: Path, env: Mapping[str, str]) -> str:
    # AppRun exports this version. Direct installed CLI launches use its manifest.
    version = env.get("NARWHAL3D_VERSION")
    if version is None:
        manifest = root / "packaging/release-manifest.json"
        if manifest.is_file():
            try:
                with manifest.open("rb") as stream:
                    data = stream.read(1_048_577)
                if len(data) > 1_048_576:
                    raise ValueError
                version = json.loads(data)["identity"]["version"]
            except (OSError, ValueError, KeyError, TypeError):
                raise LaunchError("invalid package version manifest") from None
        else:
            version = "source-unversioned"
    if type(version) is not str or not re.fullmatch(r"[0-9A-Za-z][0-9A-Za-z._+-]{0,127}", version):
        raise LaunchError("invalid product version")
    return version


def resolve_runtime(root: Path = ROOT, env: Mapping[str, str] | None = None) -> Runtime:
    """Fixed installed/artifact locations only; no PATH or request override.

    Main's release builder owns staging the binary into one of these locations.
    /tmp build outputs are deliberately NOT a production fallback.
    """
    env = os.environ if env is None else env
    key = runtime_key()
    root = Path(root).resolve()
    server_name = "narwhal-automation.exe" if key.startswith("windows-") else "narwhal-automation"
    server = _executable((root / "runtime" / key / "bin" / server_name,
                          root / "artifacts/automation" / key / server_name))
    if key.startswith("macos-"):
        candidates = (root / "tools/blender-patched/Blender.app/Contents/MacOS/Blender",
                      root / "tools/Blender.app/Contents/MacOS/Blender")
    elif key.startswith("windows-"):
        candidates = (root / "tools/blender-patched/blender.exe",
                      root / "tools/blender-5.2.2-windows-x64/blender.exe")
    else:
        candidates = (root / "tools/blender-patched/blender",)
        if key == "linux-x86_64":
            candidates += (root / "tools/blender-5.2.2-linux-x64/blender",)
    app = _executable(candidates)
    bootstrap = root / "launch/bootstrap.py"
    if not bootstrap.is_file():
        raise LaunchError("normal application bootstrap missing")
    return Runtime(root, app, server, bootstrap, key, product_version(root, env))


def _launch_policy_candidates(runtime: Runtime) -> tuple[Path, ...]:
    """Fixed locations for the native launch-policy helper, staged beside the server.

    No PATH or environment override: incoming bytes and inherited environment
    never choose an executable (mirrors resolve_runtime). Source checkouts
    also find the cargo-built helper under native/automation_core/target.
    """
    name = ("narwhal-automation-launch-policy.exe" if runtime.key.startswith("windows-")
            else "narwhal-automation-launch-policy")
    root = Path(runtime.root)
    candidates = [root / "runtime" / runtime.key / "bin" / name,
                  root / "artifacts/automation" / runtime.key / name,
                  root / "native/automation_core/target/release" / name,
                  root / "native/automation_core/target/debug" / name]
    triples = {"linux-x86_64": "x86_64-unknown-linux-gnu",
               "linux-arm64": "aarch64-unknown-linux-gnu",
               "macos-x86_64": "x86_64-apple-darwin",
               "macos-arm64": "aarch64-apple-darwin",
               "windows-x86_64": "x86_64-pc-windows-msvc",
               "windows-arm64": "aarch64-pc-windows-msvc"}
    triple = triples.get(runtime.key)
    if triple is not None:
        candidates += [root / "native/automation_core/target" / triple / "release" / name,
                       root / "native/automation_core/target" / triple / "debug" / name]
    return tuple(candidates)


def _launch_policy_path(runtime: Runtime) -> Path:
    for candidate in _launch_policy_candidates(runtime):
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise LaunchError("required native launch-policy helper missing; ask Main to package the automation runtime")


def _open_launch_policy(runtime: Runtime) -> subprocess.Popen[bytes]:
    """Spawn ONE persistent native `mcp-static-logs` filter for a launched server.

    The helper owns the static-log redaction policy (McpStaticLogs); this
    launcher only forwards bytes to/from it. A missing/unstartable helper
    refuses by name instead of silently falling back to Python filtering.
    """
    path = _launch_policy_path(runtime)
    kwargs: dict = {}
    if runtime.key.startswith("windows-"):
        kwargs["creationflags"] = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
    else:
        kwargs["start_new_session"] = True
    try:
        return subprocess.Popen(
            [str(path), "mcp-static-logs"], cwd=runtime.root,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            close_fds=True, **kwargs)
    except OSError:
        raise LaunchError("native launch-policy helper failed to start; ask Main to package the automation runtime") from None


def _forward_stderr_to_log_filter(source: BinaryIO, log_filter: subprocess.Popen[bytes]) -> None:
    """Windows pump: copy server stderr bytes into the native helper's stdin.

    Byte forwarding only -- no log policy lives in Python.
    """
    stdin = log_filter.stdin
    assert stdin is not None
    try:
        while True:
            chunk = source.read(4096)
            if not chunk:
                return
            stdin.write(chunk)
            stdin.flush()
    except (OSError, ValueError):
        return
    finally:
        try:
            stdin.close()
        except (OSError, ValueError):
            pass


def _forward_filtered_logs(source: BinaryIO, errors: TextIO) -> None:
    """Windows pump: copy helper stdout (already-filtered static lines) to errors."""
    try:
        while True:
            chunk = source.read(4096)
            if not chunk:
                return
            errors.write(chunk.decode("ascii", errors="replace"))
            errors.flush()
    except (OSError, ValueError, AttributeError):
        return


def application_environment(runtime: Runtime, private_dir: Path, fd: int | None, nonce: str,
                            environ: Mapping[str, str], *,
                            bridge_addr: str | None = None,
                            lifetime_addr: str | None = None,
                            token: str | None = None) -> dict[str, str]:
    # No inherited provider tokens, PYTHONPATH, LD_PRELOAD, shell hooks, startup
    # document/welcome requests or executable overrides. Desktop display authority
    # is necessary for this private visible app, but never passed to Rust.
    if runtime.key.startswith("windows-"):
        keep = ("SYSTEMROOT", "WINDIR", "COMSPEC", "USERPROFILE", "LOCALAPPDATA",
                "APPDATA", "TEMP", "TMP", "NUMBER_OF_PROCESSORS",
                "PROCESSOR_ARCHITECTURE", "PATHEXT")
    else:
        keep = ("HOME", "USER", "LOGNAME", "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY",
                "XDG_RUNTIME_DIR", "LANG", "LC_ALL", "LC_CTYPE", "TZ")
    env = {key: environ[key] for key in keep if key in environ}
    bin_dir = runtime.root / "runtime" / runtime.key / "bin"
    if runtime.key.startswith("windows-"):
        sys_root = environ.get("SYSTEMROOT", r"C:\Windows")
        path_val = str(bin_dir) + os.pathsep + str(Path(sys_root) / "System32") + os.pathsep + sys_root
    else:
        path_val = str(bin_dir) + os.pathsep + "/usr/bin:/bin"
    env.update({
        "PATH": path_val,
        "PYTHONNOUSERSITE": "1", "PYTHONDONTWRITEBYTECODE": "1",
        "BLENDER_USER_CONFIG": str(private_dir / "blender"),
        "XDG_CONFIG_HOME": str(private_dir / "config"),
        "XDG_DATA_HOME": str(private_dir / "data"),
        "XDG_CACHE_HOME": str(private_dir / "cache"),
        # Recent/recovery paths use this override, not XDG_DATA_HOME alone.
        "NARWHAL3D_DATA_DIR": str(private_dir / "data/narwhal3d"),
        "NARWHAL3D_SETTINGS_FILE": str(private_dir / "preferences.json"),
        "NARWHAL3D_LOG_DIR": str(private_dir / "logs"),
        "NARWHAL3D_VERSION": runtime.version,
        "NARWHAL3D_DEFER_FIRST_PRESENT": "1", "NARWHAL3D_STATUSBAR_HEIGHT": "37",
        "NARWHAL_AUTOMATION_OPT_IN": OPT_IN,
        "NARWHAL_AUTOMATION_ROOT": str(runtime.root),
        "NARWHAL_AUTOMATION_SESSION": nonce,
    })
    if runtime.key.startswith("windows-"):
        if bridge_addr is None or lifetime_addr is None or token is None:
            raise LaunchError("Windows loopback bridge parameters required")
        env["NARWHAL_AUTOMATION_ADDR"] = bridge_addr
        env["NARWHAL_AUTOMATION_LIFETIME_ADDR"] = lifetime_addr
        env["NARWHAL_AUTOMATION_TOKEN"] = token
    else:
        env["NARWHAL_AUTOMATION_FD"] = str(fd)
    # Match the normal source launch's fixed native-core precedence without
    # invoking its desktop installer or welcome process (which would own the FD).
    target = {"linux-x86_64": "x86_64-unknown-linux-gnu",
              "linux-arm64": "aarch64-unknown-linux-gnu",
              "macos-x86_64": "x86_64-apple-darwin",
              "macos-arm64": "aarch64-apple-darwin",
              "windows-x86_64": "x86_64-pc-windows-msvc",
              "windows-arm64": "aarch64-pc-windows-msvc"}[runtime.key]
    if runtime.key.startswith("windows-"):
        prefix, suffix = "", ".dll"
    else:
        prefix, suffix = "lib", ".dylib" if runtime.key.startswith("macos-") else ".so"
    for core in ("pure", "selection", "cdr", "geometry", "platform"):
        name = f"{prefix}narwhal_{core}_core{suffix}"
        for candidate in (runtime.root / "narwhal3d/native" / name, bin_dir / name,
                          runtime.root / "native" / f"{core}_core" / "target" / target / "release" / name,
                          runtime.root / "native" / f"{core}_core" / "target/release" / name):
            if candidate.is_file():
                env[f"NARWHAL_{core.upper()}_CORE"] = str(candidate)
                break
    doc_name = "narwhal-document-core.exe" if runtime.key.startswith("windows-") else "narwhal-document-core"
    document = bin_dir / doc_name
    if document.is_file():
        env["NARWHAL_DOCUMENT_CORE"] = str(document)
    if runtime.key.startswith("linux-"):
        libraries = runtime.app.parent / "5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs"
        if libraries.is_dir():
            env["LD_LIBRARY_PATH"] = str(libraries)
    return env


def reap_owned(children: Sequence[subprocess.Popen[bytes]]):
    """Signal only Popen handles created here; never process names/groups."""
    alive = []
    for child in children:
        if child.poll() is None:
            try:
                child.terminate()
            except ProcessLookupError:
                pass
            alive.append(child)
    deadline = time.monotonic() + 2.0
    for child in alive:
        try:
            child.wait(timeout=max(0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            try:
                child.kill()
            except ProcessLookupError:
                pass
    deadline = time.monotonic() + 2.0
    unreaped = False
    for child in children:
        try:
            child.wait(timeout=max(0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            unreaped = True
    if unreaped:
        # Still reap the other child if one is in OS-level uninterruptible sleep.
        raise LaunchError("owned child did not exit after bounded kill")


class PrivateConfig:
    """Retain configuration if the app might live; never kill it for cleanup.

    No daemon/PID-based janitor: once detached we cannot safely prove the app has
    exited. Retained directories require manual cleanup after closing the app.
    """
    def __init__(self):
        self.path = Path(tempfile.mkdtemp(prefix="narwhal-mcp-"))
        self.app = None
        self.launch_attempted = False

    def __enter__(self):
        return self

    def __exit__(self, *_exception):
        if self.app is None:
            if self.launch_attempted:
                return  # An interrupted/failed spawn may be ambiguous.
        elif self.app.poll() is None:
            return
        else:
            self.app.wait(timeout=0)  # Already exited, never signal it.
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
    log_filter = None
    stderr_thread = None
    log_output_thread = None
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
        log_filter = _open_launch_policy(runtime)
        children.append(log_filter)
        assert log_filter.stdin is not None and log_filter.stdout is not None
        stderr_thread = threading.Thread(
            target=_forward_stderr_to_log_filter, args=(server.stderr, log_filter), daemon=True)
        stderr_thread.start()
        log_output_thread = threading.Thread(
            target=_forward_filtered_logs, args=(log_filter.stdout, errors), daemon=True)
        log_output_thread.start()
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
            if log_output_thread is not None:
                log_output_thread.join(timeout=1.0)
            if server is not None and server.stderr is not None:
                try:
                    server.stderr.close()
                except OSError:
                    pass
            if log_filter is not None:
                for stream in (log_filter.stdin, log_filter.stdout):
                    if stream is not None:
                        try:
                            stream.close()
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
        # Native log-filter state: the helper owns redaction policy; Python
        # only queues bounded bytes for its stdin and forwards its stdout.
        log_filter = None
        log_to_filter = bytearray()
        log_filter_fd = -1
        log_output_fd = -1
        log_writing = False
        log_paused = False
        log_drained = False
        server_stderr_stream = None
        with selectors.SelectSelector() as poll:
            poll.register(input_fd, selectors.EVENT_READ, "input")
            poll.register(server_end, selectors.EVENT_READ, "ready")
            poll.register(life_parent, selectors.EVENT_READ, "lifetime")

            def flush_log_bytes(drain_deadline):
                """Write queued stderr to the helper, applying bounded backpressure."""
                while log_to_filter and time.monotonic() < drain_deadline:
                    try:
                        sent = os.write(log_filter_fd, log_to_filter[:4096])
                        del log_to_filter[:sent]
                    except BlockingIOError:
                        time.sleep(0.01)
                    except OSError:
                        return False
                return not log_to_filter

            def drain_log_filter():
                """Flush queued stderr to the helper and forward its remaining output.

                Called before returning on server exit / EOF / revocation so a
                static status line the server wrote just before exiting is
                delivered through the helper instead of being lost in its pipe.
                Bounded policy: server stderr is read until EOF or a wall-clock
                deadline (never buffered past MAX_PENDING: excess bytes are
                pushed to the helper as they arrive), then helper output is
                forwarded until EOF or its own bounded deadline.
                """
                nonlocal log_drained
                if log_filter is None or log_drained:
                    return
                log_drained = True
                read_deadline = time.monotonic() + 1.0
                if server_stderr_stream is not None:
                    try:
                        poll.unregister(server_stderr_stream)
                    except (KeyError, ValueError, OSError):
                        pass
                    stderr_fd = server_stderr_stream.fileno()
                    while time.monotonic() < read_deadline:
                        try:
                            readable, _, _ = select.select(
                                [stderr_fd], [], [],
                                max(0.0, read_deadline - time.monotonic()))
                        except (OSError, ValueError):
                            break
                        if not readable:
                            break
                        try:
                            chunk = os.read(stderr_fd, 4096)
                        except BlockingIOError:
                            continue
                        except OSError:
                            break
                        if not chunk:
                            break
                        log_to_filter.extend(chunk)
                        if not flush_log_bytes(read_deadline):
                            break
                for registered in (log_filter.stdout, log_filter_fd):
                    if registered is None or registered == -1:
                        continue
                    try:
                        poll.unregister(registered)
                    except (KeyError, ValueError, OSError):
                        pass
                flush_log_bytes(read_deadline)
                if log_filter.stdin is not None:
                    try:
                        log_filter.stdin.close()
                    except (OSError, ValueError):
                        pass
                output_deadline = time.monotonic() + 1.0
                while time.monotonic() < output_deadline:
                    readable, _, _ = select.select(
                        [log_output_fd], [], [], max(0.0, output_deadline - time.monotonic()))
                    if not readable:
                        break
                    try:
                        chunk = os.read(log_output_fd, 4096)
                    except BlockingIOError:
                        continue
                    except OSError:
                        break
                    if not chunk:
                        break
                    errors.write(chunk.decode("ascii", errors="replace"))
                    errors.flush()

            writing = False
            while True:
                if cancelled:
                    drain_log_filter()
                    return 130
                if app.poll() is not None:
                    raise LaunchError("private application exited; read session closed")
                if server is not None and server.poll() is not None:
                    drain_log_filter()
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
                            drain_log_filter()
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
                            server_stderr_stream = server.stderr
                            log_filter = _open_launch_policy(runtime)
                            children.append(log_filter)
                            streams.extend((log_filter.stdin, log_filter.stdout))
                            assert log_filter.stdin is not None and log_filter.stdout is not None
                            log_filter_fd = log_filter.stdin.fileno()
                            log_output_fd = log_filter.stdout.fileno()
                            os.set_blocking(log_filter_fd, False)
                            os.set_blocking(log_output_fd, False)
                            poll.register(server.stderr, selectors.EVENT_READ, "log")
                            poll.register(log_filter.stdout, selectors.EVENT_READ, "log-output")
                            server_end.close()
                            server_end = None
                    elif key.data == "lifetime":
                        if life_parent.recv(1):
                            raise LaunchError("invalid host lifetime signal")
                        drain_log_filter()
                        print("narwhal automation: read_session_closed_relaunch_session",
                              file=errors, flush=True)
                        return 0
                    elif key.data == "log":
                        # Registered server stderr -> queue for the native helper.
                        try:
                            chunk = os.read(key.fd, 4096)
                        except BlockingIOError:
                            continue
                        if not chunk:
                            poll.unregister(key.fileobj)
                        else:
                            log_to_filter.extend(chunk)
                            if len(log_to_filter) > MAX_PENDING and not log_paused:
                                poll.unregister(key.fileobj)
                                log_paused = True
                    elif key.data == "log-output":
                        # Helper stdout is already filtered; forward verbatim.
                        try:
                            chunk = os.read(key.fd, 4096)
                        except BlockingIOError:
                            continue
                        if not chunk:
                            poll.unregister(key.fileobj)
                        else:
                            errors.write(chunk.decode("ascii", errors="replace"))
                            errors.flush()
                    elif key.data == "log-write":
                        try:
                            sent = os.write(key.fd, log_to_filter[:4096])
                            del log_to_filter[:sent]
                        except BlockingIOError:
                            pass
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
                if log_filter is not None:
                    if log_to_filter and not log_writing:
                        poll.register(log_filter_fd, selectors.EVENT_WRITE, "log-write")
                        log_writing = True
                    elif not log_to_filter and log_writing:
                        poll.unregister(log_filter_fd)
                        log_writing = False
                        if log_paused and server_stderr_stream is not None:
                            poll.register(server_stderr_stream, selectors.EVENT_READ, "log")
                            log_paused = False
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
