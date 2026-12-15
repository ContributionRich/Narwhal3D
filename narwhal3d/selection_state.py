"""Thin ctypes adapter for Rust per-document ``SelLast``/``SelPrev`` state.

Rust (``native/application_core/src/selection_state.rs``) owns batch boundaries,
de-duplication, previous-vs-current selection swap, selection generation, and
the per-document state table. Python holds only weak per-model handles and
ctypes ABI marshalling; there is no Python fallback.
"""
from __future__ import annotations

import ctypes
import importlib.util
import json
import os
from pathlib import Path
import sys
import weakref
from typing import Any

_NATIVE_MOD = "narwhal3d.native_document_session"
_native = sys.modules.get(_NATIVE_MOD)
if _native is None:
    _spec = importlib.util.spec_from_file_location(
        _NATIVE_MOD, Path(__file__).with_name("native_document_session.py")
    )
    _native = importlib.util.module_from_spec(_spec)
    sys.modules[_NATIVE_MOD] = _native
    _spec.loader.exec_module(_native)

_ABI_VERSION = 1
_MIN_OUTPUT = 4096
_MAX_OUTPUT = 512 * 1024 * 1024
_MAX_REQUEST = 32 * 1024 * 1024
_READ_OPS = frozenset((
    "last_batch",
    "last_created",
    "previous_selection",
    "current_selection",
    "selection_generation",
    "snapshot_created",
))


class SelectionStateError(RuntimeError):
    """Native selection-state operation or protocol failure."""

    def __init__(self, code: str) -> None:
        self.code = str(code)
        super().__init__(f"selection_state: {self.code}")


class SelectionStateUnavailable(SelectionStateError):
    """Required native ``application_core`` selection-state ABI1 is unavailable."""


_cached_binding: tuple[str | None, Any] | None = None
_handles: "weakref.WeakKeyDictionary[Any, _ModelHandle]" = weakref.WeakKeyDictionary()


def _binding():
    global _cached_binding
    env_path = os.environ.get("NARWHAL_APPLICATION_CORE")
    if _cached_binding is not None and _cached_binding[0] == env_path:
        return _cached_binding[1]
    try:
        lib = _native.load_library()
        abi = lib.narwhal_selection_state_abi
        abi.argtypes, abi.restype = [], ctypes.c_uint32
        if abi() != _ABI_VERSION:
            raise SelectionStateUnavailable("selection-state ABI1 required; wrong ABI")
        call = lib.narwhal_selection_state_json
        call.argtypes = [_native._ByteP, ctypes.c_size_t, _native._ByteP, ctypes.c_size_t]
        call.restype = ctypes.c_ssize_t
    except SelectionStateUnavailable:
        raise
    except (_native.SessionUnavailable, AttributeError, OSError, TypeError, ctypes.ArgumentError) as exc:
        raise SelectionStateUnavailable(
            "matching application-core selection_state ABI1 required; no Python fallback"
        ) from exc
    _cached_binding = (env_path, call)
    return call


def _request(call, payload: dict[str, Any]) -> dict[str, Any]:
    op = payload["op"]
    data = json.dumps(payload, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode("utf-8")
    if len(data) > _MAX_REQUEST:
        raise SelectionStateError("request_too_large")
    in_buf = (ctypes.c_ubyte * len(data)).from_buffer_copy(data)
    capacity = _MIN_OUTPUT
    for _ in range(3):
        out_buf = (ctypes.c_ubyte * capacity)()
        size = call(in_buf, len(data), out_buf, capacity)
        if type(size) is not int or size <= 0 or size > _MAX_OUTPUT:
            raise SelectionStateError("invalid_reply")
        if size > capacity:
            if op not in _READ_OPS:
                raise SelectionStateError("mutation_reply_overflow")
            capacity = size
            continue
        reply = json.loads(bytes(out_buf[:size]).decode("utf-8"))
        if type(reply) is not dict:
            raise SelectionStateError("invalid_reply")
        if reply.get("status") == "error":
            raise SelectionStateError(reply.get("code", "unknown_error"))
        if reply.get("status") != "ok":
            raise SelectionStateError("invalid_reply")
        return reply
    raise SelectionStateError("output_negotiation_exhausted")


class _ModelHandle:
    __slots__ = ("doc_id", "call", "stamp_gen", "stamp_obj", "closed")

    def __init__(self, doc_id: int, call) -> None:
        self.doc_id = doc_id
        self.call = call
        self.stamp_gen = -1
        self.stamp_obj = object()
        self.closed = False

    def close(self) -> None:
        if self.closed:
            return
        self.closed = True
        try:
            _request(self.call, {"op": "close", "doc": self.doc_id})
        except Exception:
            pass

    def __del__(self) -> None:
        self.close()


def _ensure_handle(model: Any) -> _ModelHandle:
    call = _binding()
    handle = _handles.get(model)
    if handle is None or handle.closed or handle.call is not call:
        reply = _request(call, {"op": "create"})
        handle = _ModelHandle(int(reply["doc"]), call)
        _handles[model] = handle
    return handle


def _existing_handle(model: Any) -> _ModelHandle | None:
    call = _binding()
    handle = _handles.get(model)
    if handle is None or handle.closed or handle.call is not call:
        return None
    return handle


def record_created(model: Any, name: str) -> None:
    """Record that ``name`` was created (a "last created object" for ``SelLast``)."""
    h = _ensure_handle(model)
    _request(h.call, {"op": "record_created", "doc": h.doc_id, "name": str(name)})


def begin_command(model: Any) -> None:
    """Mark the start of a command; its first ``record_created`` begins a new batch."""
    h = _ensure_handle(model)
    _request(h.call, {"op": "begin_command", "doc": h.doc_id})


def last_batch(model: Any) -> list[str]:
    """Return the names created by the most recent creating command (``SelLast``)."""
    h = _existing_handle(model)
    if h is None:
        return []
    return list(_request(h.call, {"op": "last_batch", "doc": h.doc_id})["names"])


def last_created(model: Any) -> list[str]:
    """Return all names created via ``add_geometry`` in creation order."""
    h = _existing_handle(model)
    if h is None:
        return []
    return list(_request(h.call, {"op": "last_created", "doc": h.doc_id})["names"])


def selection_changed(model: Any, new_names) -> None:
    """Record that the selection changed to ``new_names``; old current becomes ``SelPrev``."""
    h = _ensure_handle(model)
    _request(h.call, {
        "op": "selection_changed",
        "doc": h.doc_id,
        "names": [str(n) for n in new_names],
    })


def previous_selection(model: Any) -> list[str] | None:
    """Return the selection set before the most recent one (``SelPrev``), or ``None``."""
    h = _existing_handle(model)
    if h is None:
        return None
    names = _request(h.call, {"op": "previous_selection", "doc": h.doc_id})["names"]
    return None if names is None else list(names)


def current_selection(model: Any) -> list[str]:
    """Return the most recently recorded current selection set."""
    h = _existing_handle(model)
    if h is None:
        return []
    return list(_request(h.call, {"op": "current_selection", "doc": h.doc_id})["names"])


def selection_stamp(model: Any) -> object:
    """Return an opaque identity token that changes on every ``selection_changed``."""
    h = _ensure_handle(model)
    gen = int(_request(h.call, {"op": "selection_generation", "doc": h.doc_id})["generation"])
    if gen != h.stamp_gen:
        h.stamp_gen = gen
        h.stamp_obj = object()
    return h.stamp_obj


def remove_created(model: Any, names) -> None:
    """Remove ``names`` from the document's created and current-batch histories."""
    h = _existing_handle(model)
    drop = [str(n) for n in names]
    if h is None or not drop:
        return
    _request(h.call, {"op": "remove_created", "doc": h.doc_id, "names": drop})


def snapshot_created(model: Any) -> dict[str, Any] | None:
    """Capture ``created``, ``batch``, and ``pending_batch`` for rollback, or ``None``."""
    h = _existing_handle(model)
    if h is None:
        return None
    reply = _request(h.call, {"op": "snapshot_created", "doc": h.doc_id})
    return {
        "created": list(reply["created"]),
        "batch": None if reply["batch"] is None else list(reply["batch"]),
        "pending_batch": bool(reply["pending_batch"]),
    }


def restore_created(model: Any, snapshot: dict[str, Any] | None) -> None:
    """Restore ``created``, ``batch``, and ``pending_batch`` from ``snapshot_created``."""
    if snapshot is None:
        h = _existing_handle(model)
        if h is None:
            return
        cur = _request(h.call, {"op": "current_selection", "doc": h.doc_id})
        prev = _request(h.call, {"op": "previous_selection", "doc": h.doc_id})["names"]
        if not cur["names"] and prev is None and int(cur["generation"]) == 0:
            clear(model)
        else:
            _request(h.call, {
                "op": "restore_created",
                "doc": h.doc_id,
                "created": [],
                "batch": None,
                "pending_batch": False,
            })
        return
    h = _ensure_handle(model)
    _request(h.call, {
        "op": "restore_created",
        "doc": h.doc_id,
        "created": [str(n) for n in snapshot["created"]],
        "batch": None if snapshot["batch"] is None else [str(n) for n in snapshot["batch"]],
        "pending_batch": bool(snapshot["pending_batch"]),
    })


def created_state(model: Any) -> dict[str, list[str]]:
    """Return ``{'created': [...]}`` (plus ``'batch'`` if set), or ``{}`` when untracked."""
    snap = snapshot_created(model)
    if snap is None:
        return {}
    out = {"created": snap["created"]}
    if snap["batch"] is not None:
        out["batch"] = snap["batch"]
    return out


def clear(model: Any) -> None:
    """Drop state for a single document."""
    _binding()
    handle = _handles.pop(model, None)
    if handle is not None:
        handle.close()


def clear_all() -> None:
    """Drop every document's state (test isolation)."""
    call = _binding()
    for handle in list(_handles.values()):
        handle.closed = True
    _handles.clear()
    _request(call, {"op": "clear_all"})
