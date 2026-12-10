"""Required Rust-backed Gumball extrude-mode routing and extrusion planning.

Python owns only Blender/UI event glue, ctypes marshalling to
``narwhal_pure_core``, OCCT BRep execution, durable recipe construction, and
single-step Undo recording. No Python fallback implementation exists.
"""
from __future__ import annotations

import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"

_OK = 0
_ERR_INVALID = -1
_ERR_IN_PLANE = -2
_ERR_CLOSED_SOLID = -3

_SENTINEL_U32 = 0xA5A5_5A5A

_HANDLE_TO_CODE = {
    "move": 1,
    "rotate": 2,
    "scale": 3,
    "origin": 4,
    "plane": 5,
    "extrude_handle": 6,
    "menu": 7,
}

_CODE_TO_MODE = {
    1: "move",
    2: "rotate",
    3: "scale",
    4: "origin",
    5: "plane",
    6: "scale2d",
    7: "scale3d",
    8: "menu",
    9: "extrude",
    10: "extrude_axis",
    11: "extrude_plane",
    12: "extrude_scale",
    13: "extrude_open",
    14: "extrude_both",
    15: "cut",
}

_EXTRUDE_MODE_TO_CODE = {
    "extrude_axis": 10,
    "extrude_plane": 11,
    "extrude_scale": 12,
}

_CODE_TO_OP = {
    1: "UNION",
    2: "DIFFERENCE",
}

_CODE_TO_STRATEGY = {
    1: "single_face",
    2: "open_polysurface_solid",
    3: "open_polysurface_open",
}

_F64P = ctypes.POINTER(ctypes.c_double)
_U32P = ctypes.POINTER(ctypes.c_uint32)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeGumballExtrudeError(RuntimeError):
    """Required native Gumball extrude support is missing, stale, or invalid."""


class InPlaneExtrudeAxisError(ValueError):
    """The extrusion axis lies in the selected face's plane."""


class ClosedSolidPolysurfaceError(ValueError):
    """Whole-polysurface extrusion was requested on an airtight closed solid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeGumballExtrudeError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _bindings():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeGumballExtrudeError(
                    f"Gumball extrude native ABI mismatch: {path}"
                )

            fn_mode = lib.narwhal_pure_core_gumball_drag_mode_v1
            fn_mode.argtypes = [
                ctypes.c_uint32,
                ctypes.c_uint32,
                ctypes.c_uint32,
                _U32P,
                _U32P,
            ]
            fn_mode.restype = ctypes.c_int32

            fn_face = lib.narwhal_pure_core_plan_face_extrude_v1
            fn_face.argtypes = [
                ctypes.c_uint32,
                _F64P,
                _F64P,
                ctypes.c_double,
                _F64P,
                _U32P,
            ]
            fn_face.restype = ctypes.c_int32

            fn_poly = lib.narwhal_pure_core_plan_polysurface_extrude_v1
            fn_poly.argtypes = [
                ctypes.c_size_t,
                ctypes.c_uint32,
                ctypes.c_uint32,
                _F64P,
                ctypes.c_double,
                _F64P,
                _U32P,
            ]
            fn_poly.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeGumballExtrudeError(
                f"required Gumball extrude native library missing or stale: {path}: {exc}"
            ) from exc
        bundle = (fn_mode, fn_face, fn_poly)
        _cache = (signature, bundle, lib)
        return bundle


def _pack_vec3(vec, label):
    try:
        vals = [float(c) for c in vec]
    except (TypeError, ValueError) as exc:
        raise ValueError(f"{label} must be a 3-element numeric vector") from exc
    if len(vals) != 3 or not all(math.isfinite(c) for c in vals):
        raise ValueError(f"{label} must contain 3 finite coordinates")
    return (ctypes.c_double * 3)(vals[0], vals[1], vals[2])


def drag_mode(kind, shift=False, ctrl=False):
    """Route ``(kind, shift, ctrl)`` through Rust and return ``(mode, implemented)``."""
    global _native_calls
    handle_code = _HANDLE_TO_CODE.get(kind)
    if handle_code is None:
        raise ValueError(f"unknown Gumball handle kind: {kind!r}")
    fn_mode, _, _ = _bindings()
    out_mode = ctypes.c_uint32(_SENTINEL_U32)
    out_impl = ctypes.c_uint32(_SENTINEL_U32)
    rc = fn_mode(
        ctypes.c_uint32(handle_code),
        ctypes.c_uint32(1 if shift else 0),
        ctypes.c_uint32(1 if ctrl else 0),
        ctypes.byref(out_mode),
        ctypes.byref(out_impl),
    )
    _native_calls += 1
    if rc != _OK:
        raise NativeGumballExtrudeError(
            f"narwhal_pure_core_gumball_drag_mode_v1 rejected input (rc={rc})"
        )
    mode = _CODE_TO_MODE.get(out_mode.value)
    if mode is None or out_impl.value not in (0, 1):
        raise NativeGumballExtrudeError(
            f"narwhal_pure_core_gumball_drag_mode_v1 returned invalid result "
            f"(mode={out_mode.value}, implemented={out_impl.value})"
        )
    return mode, bool(out_impl.value)


def plan_face_extrude(mode, axis_dir, face_normal, distance):
    """Plan exact face push/pull vector and boolean op (``UNION`` or ``DIFFERENCE``)."""
    global _native_calls
    mode_code = _EXTRUDE_MODE_TO_CODE.get(mode)
    if mode_code is None:
        raise ValueError(f"unsupported Gumball face extrude mode: {mode!r}")
    ax_buf = _pack_vec3(axis_dir, "axis_dir")
    n_buf = _pack_vec3(face_normal, "face_normal")
    d = float(distance)
    if not math.isfinite(d) or d == 0.0:
        raise ValueError("the extrusion distance must be finite and non-zero")
    _, fn_face, _ = _bindings()
    out_vec = (ctypes.c_double * 3)(math.nan, math.nan, math.nan)
    out_op = ctypes.c_uint32(_SENTINEL_U32)
    rc = fn_face(
        ctypes.c_uint32(mode_code),
        ax_buf,
        n_buf,
        ctypes.c_double(d),
        out_vec,
        ctypes.byref(out_op),
    )
    _native_calls += 1
    if rc == _ERR_IN_PLANE:
        raise InPlaneExtrudeAxisError(
            "the extrude axis lies in the face's plane, so it cannot push or pull it"
        )
    if rc != _OK:
        raise ValueError(f"invalid Gumball face extrusion parameters (rc={rc})")
    vec = (float(out_vec[0]), float(out_vec[1]), float(out_vec[2]))
    op = _CODE_TO_OP.get(out_op.value)
    if op is None or not all(math.isfinite(c) for c in vec):
        raise NativeGumballExtrudeError(
            f"narwhal_pure_core_plan_face_extrude_v1 returned invalid result (op={out_op.value})"
        )
    return vec, op


def plan_polysurface_extrude(face_count, is_closed_solid, solid, axis_dir, distance):
    """Plan whole-surface / whole-polysurface extrusion vector and strategy."""
    global _native_calls
    if isinstance(face_count, bool) or not isinstance(face_count, int) or face_count < 0:
        raise ValueError(f"face_count must be a non-negative integer (got {face_count!r})")
    ax_buf = _pack_vec3(axis_dir, "axis_dir")
    d = float(distance)
    if not math.isfinite(d) or d == 0.0:
        raise ValueError("the extrusion distance must be finite and non-zero")
    _, _, fn_poly = _bindings()
    out_vec = (ctypes.c_double * 3)(math.nan, math.nan, math.nan)
    out_strategy = ctypes.c_uint32(_SENTINEL_U32)
    rc = fn_poly(
        ctypes.c_size_t(face_count),
        ctypes.c_uint32(1 if is_closed_solid else 0),
        ctypes.c_uint32(1 if solid else 0),
        ax_buf,
        ctypes.c_double(d),
        out_vec,
        ctypes.byref(out_strategy),
    )
    _native_calls += 1
    if rc == _ERR_CLOSED_SOLID:
        raise ClosedSolidPolysurfaceError(
            "extruding a closed solid as a whole polysurface is not supported -- "
            "pick one of its faces (Ctrl+Shift) to push or pull it"
        )
    if rc != _OK:
        raise ValueError(f"invalid Gumball polysurface extrusion parameters (rc={rc})")
    vec = (float(out_vec[0]), float(out_vec[1]), float(out_vec[2]))
    strategy = _CODE_TO_STRATEGY.get(out_strategy.value)
    if strategy is None or not all(math.isfinite(c) for c in vec):
        raise NativeGumballExtrudeError(
            f"narwhal_pure_core_plan_polysurface_extrude_v1 returned invalid result "
            f"(strategy={out_strategy.value})"
        )
    return vec, strategy


def native_call_count():
    """Return the number of native Gumball extrude ABI invocations."""
    return _native_calls


def _reset_cache_for_tests():
    """Clear the cached CDLL binding so tests can exercise env-override paths."""
    global _cache
    with _lock:
        _cache = None
