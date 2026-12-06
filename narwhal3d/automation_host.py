"""OURS: opt-in lifecycle glue for the normal application's read-only MCP host.

Python is needed for Blender's main-thread timers and AppState identity. Rust
continues to own MCP parsing, admission, cancellation and the read allowlist.
Importing this module has no lifecycle effects. Main owns calling attach/close.
"""
from __future__ import annotations

import hmac
import os
from pathlib import Path
import re
import socket
import sys
import time

from .automation_bridge import MainThreadBridge, POLL_INTERVAL, register_timer, unregister_timer
from .automation_tools import ApplicationReader, require_main_thread

OPT_IN = "new-app-read-only-v1"
READY_PREFIX = b"narwhal-automation-ready-v1 "
AUTH_PREFIX = b"narwhal-automation-auth-v1 "
AUTH_OK_PREFIX = b"narwhal-automation-auth-ok-v1 "
_TOKEN_RE = re.compile(r"[0-9a-f]{64}\Z")
_LOOPBACK_ADDR_RE = re.compile(r"127\.0\.0\.1:([1-9][0-9]{0,4})\Z")
_MAX_AUTH_LINE = 128
REVOKED = "narwhal automation: document_changed_relaunch_session"
CLOSED = "narwhal automation: read_session_closed_relaunch_session"
_ROOT = Path(__file__).resolve().parents[1]
_session = None


class _Host:
    def __init__(self, endpoint, app_state, version, nonce, lifetime, *, modeling=False):
        self._lifetime = lifetime
        self._app = app_state
        self._model = app_state.model
        self._file = self._model.file
        self._reader = ApplicationReader(app_state, version)
        if modeling:
            from .ai_modeling import ModelingReader
            self._reader = ModelingReader(app_state, version, nonce, self._modeling_scope)
        self._bridge = MainThreadBridge(endpoint, self._reader, nonce)
        self._endpoint = endpoint
        self._ready = bytearray(READY_PREFIX + nonce.encode("ascii") + b"\n")
        self._deadline = time.monotonic() + 120.0
        # Register this wrapper, not the unguarded bridge pump.
        self._timer_callback = self.pump

    def _modeling_scope(self):
        from . import state
        if (self.closed or state.app_state is not self._app or self._app.model is not self._model
                or self._model.file is not self._file):
            raise ValueError('modeling_session_closed')

    @property
    def closed(self):
        return self._bridge.closed

    def _close_transport(self):
        self._bridge.close()
        if hasattr(self._reader, 'close'):
            self._reader.close()
        self._lifetime.close()  # EOF only: revoke MCP, never request app shutdown.

    def close(self):
        require_main_thread()
        self._close_transport()
        try:
            unregister_timer(self)
        except Exception:
            # Blender teardown may already have removed timers. Any surviving
            # callback sees a closed bridge and cannot perform another read.
            pass

    def pump(self):
        require_main_thread()
        if self.closed:
            return None
        try:
            from . import state
            if (state.app_state is not self._app or self._app.model is not self._model
                    or self._model.file is not self._file):
                self._close_transport()
                print(REVOKED, file=sys.stderr, flush=True)
                return None
            if self._ready:
                if time.monotonic() >= self._deadline:
                    self._close_transport()
                    return None
                # Registration starts asynchronous layout. Do not announce a usable
                # host until the normal UI has actually signalled readiness.
                if os.environ.get("NARWHAL3D_UI_READY") != "1":
                    if self._bridge._eof():
                        self._close_transport()
                        return None
                    return POLL_INTERVAL
                try:
                    sent = self._endpoint.send(self._ready)
                except (BlockingIOError, InterruptedError):
                    return POLL_INTERVAL
                if not sent:
                    self._close_transport()
                    return None
                del self._ready[:sent]
                return POLL_INTERVAL
            result = self._bridge.pump()
            if result is None:
                self._close_transport()
                print(CLOSED, file=sys.stderr, flush=True)
            return result
        except Exception:
            self._close_transport()
            return None


def _parse_loopback_addr(text):
    """OURS: Strictly parse 127.0.0.1:<nonzero-port> for Windows loopback transport."""
    match = _LOOPBACK_ADDR_RE.fullmatch(text)
    if match is None:
        raise ValueError
    port = int(match.group(1))
    if not (1 <= port <= 65535):
        raise ValueError
    return ("127.0.0.1", port)


def _connect_windows_loopback(addr, token):
    """OURS: Connect to launcher loopback listener and mutually authenticate."""
    channel = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        deadline = time.monotonic() + 5.0

        def set_remaining():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise ValueError
            channel.settimeout(remaining)

        set_remaining()
        channel.connect(addr)
        local = channel.getsockname()
        peer = channel.getpeername()
        if local[0] != "127.0.0.1" or peer[0] != "127.0.0.1":
            raise ValueError
        try:
            channel.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        except OSError:
            pass
        set_remaining()
        channel.sendall(AUTH_PREFIX + token.encode("ascii") + b"\n")
        line = bytearray()
        while True:
            set_remaining()
            byte = channel.recv(1)
            if not byte:
                raise ValueError
            if byte == b"\n":
                break
            if len(line) >= _MAX_AUTH_LINE:
                raise ValueError
            line.extend(byte)
        expected = AUTH_OK_PREFIX + token.encode("ascii")
        if not hmac.compare_digest(bytes(line), expected):
            raise ValueError
        channel.setblocking(False)
        return channel
    except Exception:
        channel.close()
        raise


def attach_inherited(app_state, version):
    """Main-thread hook AFTER normal add-on registration; returns host or None.

    Consumes the environment capability once. No opt-in means a no-op. An invalid
    opt-in fails closed with a static ValueError, never an exception payload.
    Main must pass the real state singleton and package version, not bl_info.
    No listener, process creation, arbitrary code or model mutation occurs here.
    """
    global _session
    require_main_thread()
    modeling = os.environ.get('NARWHAL_AUTOMATION_OPT_IN') == 'new-app-reviewed-modeling-v1'
    if os.environ.get("NARWHAL_AUTOMATION_OPT_IN") != OPT_IN and not modeling:
        return None
    values = {key: os.environ.pop(key, "") for key in (
        "NARWHAL_AUTOMATION_OPT_IN", "NARWHAL_AUTOMATION_FD",
        "NARWHAL_AUTOMATION_SESSION", "NARWHAL_AUTOMATION_ROOT",
        "NARWHAL_AUTOMATION_LIFETIME_FD", "NARWHAL_AUTOMATION_ADDR",
        "NARWHAL_AUTOMATION_LIFETIME_ADDR", "NARWHAL_AUTOMATION_TOKEN")}
    endpoint = lifetime = None
    try:
        if sys.platform == "win32":
            # OURS: Windows authenticated loopback TCP transport (no listener here).
            token = values["NARWHAL_AUTOMATION_TOKEN"]
            if not _TOKEN_RE.fullmatch(token):
                raise ValueError
            bridge_addr = _parse_loopback_addr(values["NARWHAL_AUTOMATION_ADDR"])
            life_addr = _parse_loopback_addr(values["NARWHAL_AUTOMATION_LIFETIME_ADDR"])
            if bridge_addr == life_addr:
                raise ValueError
            endpoint = _connect_windows_loopback(bridge_addr, token)
            lifetime = _connect_windows_loopback(life_addr, token)
        else:
            if os.name != "posix" or sys.platform.startswith(("win", "cygwin", "msys")):
                raise ValueError
            fd_text = values["NARWHAL_AUTOMATION_FD"]
            life_text = values["NARWHAL_AUTOMATION_LIFETIME_FD"]
            if any(not re.fullmatch(r"[0-9]{1,10}", text) or int(text) < 3
                   for text in (fd_text, life_text)) or int(fd_text) == int(life_text):
                raise ValueError
            # Both are launcher-owned connected capabilities; never wrap stdin/out/err.
            endpoint = socket.socket(fileno=int(fd_text))
            lifetime = socket.socket(fileno=int(life_text))
            for channel in (endpoint, lifetime):
                os.set_inheritable(channel.fileno(), False)
                if (channel.family != socket.AF_UNIX
                        or channel.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE) != socket.SOCK_STREAM
                        or channel.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN)):
                    raise ValueError
                channel.getpeername()
        if values["NARWHAL_AUTOMATION_ROOT"] != str(_ROOT):
            raise ValueError
        if not re.fullmatch(r"[0-9a-f]{32}", values["NARWHAL_AUTOMATION_SESSION"]):
            raise ValueError
        if (type(version) is not str or not re.fullmatch(r"[0-9A-Za-z][0-9A-Za-z._+-]{0,127}", version)
                or version != os.environ.get("NARWHAL3D_VERSION")):
            raise ValueError
        from . import state
        if state.app_state is not app_state or app_state.model is None or app_state.model.file is None:
            raise ValueError
        if _session is not None:
            raise ValueError
        _session = _Host(endpoint, app_state, version,
                         values["NARWHAL_AUTOMATION_SESSION"], lifetime, modeling=modeling)
        register_timer(_session)
        return _session
    except Exception:
        if _session is not None:
            _session.close()
        if endpoint is not None:
            endpoint.close()
        if lifetime is not None:
            lifetime.close()
        raise ValueError("invalid_automation_launch") from None


def close():
    """Main calls BEFORE unregister/reload/document replacement; idempotent.

    Consent is intentionally not renewable inside this app. A fresh CLI launch
    is required even if an old document is subsequently restored.
    """
    require_main_thread()
    if _session is not None:
        was_open = not _session.closed
        _session.close()
        if was_open:
            print(CLOSED, file=sys.stderr, flush=True)
