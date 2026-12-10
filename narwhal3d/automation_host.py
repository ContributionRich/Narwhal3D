"""OURS: lifecycle glue for the normal application's read-only MCP host.

The host-core native pump services the channel (A7 flip): Rust's automation_core
host_service owns both inherited descriptors, framing, readiness and envelope
validation; Python keeps one execution callback per admitted request because the
readers walk the Python document model (A1/A2). There is no bpy timer and no Python
channel twin. Linux only: elsewhere an automation launch refuses by name.
Importing this module has no lifecycle effects. Main owns calling attach/close.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import socket
import sys

from .automation_tools import (ApplicationReader, ReadError, SAFE_ERRORS, TOOLS,
                               require_main_thread, validate_arguments)

OPT_IN = "new-app-read-only-v1"
CLOSED = "narwhal automation: read_session_closed_relaunch_session"
_ROOT = Path(__file__).resolve().parents[1]
_session = None


HOST_SERVICE_EXPORTS = ("narwhal_host_core_service_register",
                        "narwhal_host_core_service_unregister")


class NativeHostServiceUnavailable(RuntimeError):
    """The runtime lacks the host-core session exports (A3 input events, A7 pump)."""


def require_native_host_service():
    """At startup: the running executable must export the host-core service. Raises
    `NativeHostServiceUnavailable` naming each missing export, once, instead of an
    automation launch failing later; there is no Python timer or event twin to fall
    back to."""
    from .bridge import _executable_module
    module = _executable_module()
    missing = [name for name in HOST_SERVICE_EXPORTS if not hasattr(module, name)]
    if missing:
        raise NativeHostServiceUnavailable(
            "native host-core service is not in this runtime: the executable does not "
            "export " + ", ".join(missing))
    return True


def _main_window_context():
    """OURS: the window context the retired bpy timer gave each read.

    The host-core pump ticks at the top of wm_event_do_handlers, before any window is
    current, so `bpy.context.window` is None there and a reader that opens UI (the
    modeling review: `ai_modeling_approval('INVOKE_DEFAULT')`) fails its poll --
    MEASURED on the A7 runtime as `application_read_failed`. Python because only bpy
    can override the context; C++ could set it in the tick, at the cost of a runtime
    rebuild.
    """
    import contextlib
    try:
        import bpy
    except ImportError:  # No Blender host (the out-of-process bridge suites): no window.
        return contextlib.nullcontext()
    context = bpy.context
    if getattr(context, "window", None) is not None:
        return contextlib.nullcontext()
    windows = getattr(getattr(context, "window_manager", None), "windows", None)
    if not windows:
        return contextlib.nullcontext()
    window = windows[0]
    return context.temp_override(window=window, screen=window.screen)


class _NativeHost:
    """OURS: A7 (the only automation host). Rust's
    automation_core host_service owns both descriptors, framing, readiness and
    envelope validation, driven by the host-core native pump: no bpy timer.

    Python keeps only `_execute`, one main-thread call per admitted request,
    because the readers walk the Python document model until the native document
    service (A1/A2) exists. See docs/NATIVE_AUTOMATION_SERVICING.md.
    """

    def __init__(self, endpoint, app_state, version, nonce, lifetime, *, modeling=False):
        import ctypes
        from .ai_assistant import _load_workflow_library
        self._app = app_state
        self._model = app_state.model
        self._file = self._model.file
        self._reader = ApplicationReader(app_state, version)
        if modeling:
            from .ai_modeling import ModelingReader
            self._reader = ModelingReader(app_state, version, nonce, self._modeling_scope)
        self._closed = False
        self._handle = 0
        try:
            lib = _load_workflow_library()
        except Exception:
            print("narwhal automation: native_pump_library_unavailable", file=sys.stderr, flush=True)
            raise ValueError("native_pump_unavailable") from None
        abi = getattr(lib, "narwhal_automation_host_abi", None)
        if abi is None:
            raise ValueError("native_pump_unavailable")
        abi.restype = ctypes.c_uint32
        if abi() != 1:
            raise ValueError("native_pump_unavailable")
        self._attach_fn = lib.narwhal_automation_host_attach
        self._detach_fn = lib.narwhal_automation_host_detach
        self._closed_fn = lib.narwhal_automation_host_closed
        execute_type = ctypes.CFUNCTYPE(
            ctypes.c_int32, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p,
            ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t))
        self._attach_fn.argtypes = [ctypes.c_int32, ctypes.c_int32, ctypes.c_char_p, ctypes.c_size_t,
                                    ctypes.c_char_p, ctypes.c_size_t, execute_type, ctypes.c_size_t]
        self._attach_fn.restype = ctypes.c_int64
        self._detach_fn.argtypes = self._closed_fn.argtypes = [ctypes.c_int64]
        self._detach_fn.restype = self._closed_fn.restype = ctypes.c_int32
        # Kept alive for as long as Rust may call it (until a successful detach).
        self._callback = execute_type(self._execute)
        tools = sorted(TOOLS | set(getattr(self._reader, "modeling_tools", ())))
        tools_text = "\n".join(tools).encode("ascii")
        session = nonce.encode("ascii")
        # Rust takes ownership of duplicates; the Python sockets close here either way.
        try:
            handle = self._attach_fn(os.dup(endpoint.fileno()), os.dup(lifetime.fileno()),
                                     session, len(session), tools_text, len(tools_text),
                                     self._callback, 0)
        finally:
            endpoint.close()
            lifetime.close()
        if handle <= 0:
            reason = {-3: "host_pump_unavailable", -4: "host_pump_refused"}.get(handle, "native_pump_refused")
            print(f"narwhal automation: {reason}", file=sys.stderr, flush=True)
            raise ValueError(reason)
        self._handle = handle

    def _modeling_scope(self):
        from . import state
        if (self.closed or state.app_state is not self._app or self._app.model is not self._model
                or self._model.file is not self._file):
            raise ValueError('modeling_session_closed')

    @property
    def closed(self):
        return self._closed or not self._handle or self._closed_fn(self._handle) == 1

    def _execute(self, _userdata, tool, tool_len, arguments, arguments_len, out, capacity, out_len):
        """Status 0 result JSON, 1 static error code, 2 revoked, 3 close."""
        import ctypes
        import json
        try:
            require_main_thread()
            from . import state
            if (self._closed or state.app_state is not self._app or self._app.model is not self._model
                    or self._model.file is not self._file):
                return 2
            name = ctypes.string_at(tool, tool_len).decode("ascii")
            args = json.loads(ctypes.string_at(arguments, arguments_len).decode("utf-8"))
            try:
                if name in getattr(self._reader, "modeling_tools", ()):
                    self._reader.validate(name, args)
                else:
                    validate_arguments(name, args)
                with _main_window_context():
                    result = self._reader.read(name, args)
                if type(result) is not dict:
                    raise ReadError("read_failed")
                data = json.dumps(result, ensure_ascii=True, allow_nan=False,
                                  separators=(",", ":")).encode("ascii")
                status = 0
                if len(data) > capacity:
                    data, status = b"result_too_large", 1
            except Exception as exc:
                code = exc.args[0] if isinstance(exc, ReadError) and exc.args else None
                code = code if type(code) is str and code in SAFE_ERRORS else "read_failed"
                data, status = code.encode("ascii"), 1
            if len(data) > capacity:
                return 3      # Not even a static code fits: close, never overrun Rust's buffer.
            ctypes.memmove(out, data, len(data))
            out_len[0] = len(data)
            return status
        except BaseException:
            return 3

    def close(self):
        require_main_thread()
        self._closed = True
        if hasattr(self._reader, 'close'):
            self._reader.close()
        # NH_BUSY (5): a pump callback is running; Rust keeps the state and every
        # later call is revoked by `_closed`. Anything else freed the registration.
        if self._handle and self._detach_fn(self._handle) != 5:
            self._handle = 0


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
        if not sys.platform.startswith("linux"):
            # The native pump export is qualified on Linux only; refuse, never fall back.
            print("narwhal automation: automation_platform_not_qualified", file=sys.stderr, flush=True)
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
        # _NativeHost hands Rust duplicates and closes these sockets either way.
        _session = _NativeHost(endpoint, app_state, version,
                               values["NARWHAL_AUTOMATION_SESSION"], lifetime, modeling=modeling)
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
