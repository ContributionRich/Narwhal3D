"""Thin ctypes bridge to the Rust curve-pass & zoom re-tessellation engine (#387).

Reuses the shared `narwhal_ui_core` library handle. All fold/dirty policy,
reconciliation, segment subtraction, navigation quiet windows, zoom arming,
hysteresis, priority sorting, and density validation live in Rust
(`native/ui_core/src/curve_pass.rs`). Missing or ABI-mismatched native support
fails closed with `CurvePassNativeError`; there is no Python fallback engine.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
import json
from pathlib import Path
import sys
import weakref

if __package__:
    from . import native_textfield as _editor
else:
    _name = "_narwhal_native_textfield"
    if _name not in sys.modules:
        _spec = importlib.util.spec_from_file_location(_name, Path(__file__).with_name("native_textfield.py"))
        _mod = importlib.util.module_from_spec(_spec)
        sys.modules[_name] = _mod
        _spec.loader.exec_module(_mod)
    _editor = sys.modules[_name]

STATUS_OK, STATUS_ERR_ARG, STATUS_ERR_HANDLE, STATUS_ERR_SHORT, STATUS_ERR_POISON = 0, 1, 2, 3, 4
(
    OP_DISPLAY_CHANGED, OP_DEPSGRAPH_UPDATE, OP_BUMP_VIS, OP_CURVE_STYLE,
    OP_SYNC_PREFLIGHT, OP_SET_HIDDEN, OP_RECONCILE, OP_SYNC_DECIDE,
    OP_COMMIT_FOLD, OP_COMMIT_PLAN, OP_STATS, OP_PASS_NAMES, OP_RECORD_STALE,
    OP_INVALIDATE_FOLD, OP_NOTE_VIEW_MOTION, OP_NOTE_USER_INTERACTION,
    OP_NOTE_VIEW_WHEEL, OP_NAVIGATING, OP_NOTE_VIEW_ZOOM, OP_DISARM_RETESS,
    OP_RETESS_TICK_BEGIN, OP_RETESS_PLAN_QUEUE, OP_RECORD_DENSITY,
    OP_RECORDED_DENSITY, OP_RETESS_TICK_FINISH, OP_FORGET_DENSITIES,
) = range(26)

_bound = None
_default_engine = None


class CurvePassNativeError(RuntimeError):
    """Raised when native curve-pass support is missing, incompatible, or fails."""


def library():
    global _bound
    try:
        lib = _editor.library()
    except Exception as exc:  # noqa: BLE001
        raise CurvePassNativeError(f"narwhal_ui_core curve_pass unavailable: {exc}") from exc
    if _bound is lib:
        return lib
    try:
        lib.narwhal_ui_curve_pass_abi.argtypes = []
        lib.narwhal_ui_curve_pass_abi.restype = C.c_uint32
        abi = int(lib.narwhal_ui_curve_pass_abi())
        if abi != 1:
            raise CurvePassNativeError(f"narwhal_ui_curve_pass_abi mismatch: expected 1, got {abi}")
        lib.narwhal_ui_curve_pass_create.argtypes = [C.POINTER(C.c_uint64)]
        lib.narwhal_ui_curve_pass_create.restype = C.c_uint32
        lib.narwhal_ui_curve_pass_destroy.argtypes = [C.c_uint64]
        lib.narwhal_ui_curve_pass_destroy.restype = C.c_uint32
        lib.narwhal_ui_curve_pass_call.argtypes = [
            C.c_uint64, C.c_uint32, C.c_void_p, C.c_size_t,
            C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_curve_pass_call.restype = C.c_uint32
    except CurvePassNativeError:
        raise
    except Exception as exc:  # noqa: BLE001
        raise CurvePassNativeError(f"narwhal_ui_core missing curve_pass exports: {exc}") from exc
    _bound = lib
    return lib


def _destroy_handle(lib, handle):
    if handle:
        try:
            lib.narwhal_ui_curve_pass_destroy(C.c_uint64(handle))
        except Exception:  # noqa: BLE001
            pass


class CurvePassNative:
    """Thin ctypes handle wrapper for one Rust `CurvePassEngine` instance."""

    def __init__(self):
        self._lib = library()
        h = C.c_uint64(0)
        st = int(self._lib.narwhal_ui_curve_pass_create(C.byref(h)))
        if st != STATUS_OK or not h.value:
            raise CurvePassNativeError(f"narwhal_ui_curve_pass_create failed (status={st})")
        self._handle = int(h.value)
        self._finalizer = weakref.finalize(self, _destroy_handle, self._lib, self._handle)

    def close(self):
        if self._handle:
            h, self._handle = self._handle, 0
            self._finalizer.detach()
            self._lib.narwhal_ui_curve_pass_destroy(C.c_uint64(h))

    def call(self, op: int, payload: dict) -> dict:
        if not self._handle:
            raise CurvePassNativeError("curve_pass handle is closed")
        raw_in = json.dumps(payload, separators=(",", ":")).encode("utf-8")
        in_buf = C.create_string_buffer(raw_in, len(raw_in)) if raw_in else None
        in_ptr = C.addressof(in_buf) if in_buf is not None else 0
        cap = 4096
        for _ in range(3):
            out_buf = (C.c_uint8 * cap)()
            req = C.c_size_t(0)
            st = int(self._lib.narwhal_ui_curve_pass_call(
                C.c_uint64(self._handle), C.c_uint32(op),
                C.c_void_p(in_ptr), C.c_size_t(len(raw_in)),
                C.c_void_p(C.addressof(out_buf)), C.c_size_t(cap), C.byref(req),
            ))
            if st == STATUS_OK:
                return json.loads(bytes(out_buf[: int(req.value)]).decode("utf-8"))
            if st == STATUS_ERR_SHORT and int(req.value) > cap:
                cap = int(req.value)
                continue
            raise CurvePassNativeError(f"narwhal_ui_curve_pass_call(op={op}) failed (status={st})")
        raise CurvePassNativeError(f"narwhal_ui_curve_pass_call(op={op}) exceeded sizing retries")


def default_engine() -> CurvePassNative:
    global _default_engine
    if _default_engine is None:
        _default_engine = CurvePassNative()
    return _default_engine


def reset_default_engine() -> None:
    global _default_engine
    if _default_engine is not None:
        _default_engine.close()
        _default_engine = None
