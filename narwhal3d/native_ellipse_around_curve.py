"""Required Rust-backed perpendicular frame and axis solver for ``Ellipse AroundCurve``.

Python owns only extracting host curve parameters and marshalling caller-owned
``ctypes`` buffers to ``narwhal_pure_core``. No Python geometry solver or
silent fallback exists.
"""
from __future__ import annotations

import array
from collections import namedtuple
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_FRAME_OUT_LEN = 9
_SOLVE_IN_LEN = 16
_SOLVE_OUT_LEN = 20
_SENTINEL_F64 = 1.2345678901234567e300

_ERR_NONFINITE = 1
_ERR_DEGENERATE_TANGENT = 2
_ERR_AXIS1_ZERO_OR_COLLINEAR = 3
_ERR_AXIS2_ZERO_OR_COLLINEAR = 4

_DOUBLEP = ctypes.POINTER(ctypes.c_double)
_lock = threading.Lock()
_cache = None
_native_calls = 0

AroundCurveSolution = namedtuple(
    "AroundCurveSolution",
    ("center", "axis1", "axis2", "normal", "frame_e1", "frame_e2", "semi_a", "semi_b"),
)


class NativeEllipseAroundCurveError(RuntimeError):
    """Required native Ellipse AroundCurve support is missing, stale, or invalid."""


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
        raise NativeEllipseAroundCurveError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _bindings():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1], _cache[2]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1], _cache[2]
        try:
            lib = ctypes.CDLL(str(path))
            abi_ver = lib.narwhal_pure_core_abi_version
            abi_ver.argtypes, abi_ver.restype = [], ctypes.c_uint32
            if abi_ver() != _ABI_VERSION:
                raise NativeEllipseAroundCurveError(
                    f"pure_core ABI mismatch: {path}"
                )
            mod_ver = lib.narwhal_pure_core_ellipse_around_curve_abi_version
            mod_ver.argtypes, mod_ver.restype = [], ctypes.c_uint32
            if mod_ver() != _ABI_VERSION:
                raise NativeEllipseAroundCurveError(
                    f"Ellipse AroundCurve native ABI mismatch: {path}"
                )
            frame_fn = lib.narwhal_pure_core_curve_perp_frame_v1
            frame_fn.argtypes = [
                _DOUBLEP, ctypes.c_size_t,
                _DOUBLEP, ctypes.c_size_t,
                _DOUBLEP, ctypes.c_size_t,
            ]
            frame_fn.restype = ctypes.c_int32

            solve_fn = lib.narwhal_pure_core_ellipse_around_curve_v1
            solve_fn.argtypes = [
                _DOUBLEP, ctypes.c_size_t,
                ctypes.c_uint8,
                _DOUBLEP, ctypes.c_size_t,
            ]
            solve_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeEllipseAroundCurveError(
                f"required Ellipse AroundCurve native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, frame_fn, solve_fn, lib)
        return frame_fn, solve_fn


def _vec3(value, label):
    try:
        items = tuple(value)
    except TypeError as exc:
        raise ValueError(f"Ellipse: {label} must be a 3D point or vector") from exc
    if len(items) != 3:
        raise ValueError(f"Ellipse: {label} must have 3 coordinates")
    out = []
    for coord in items:
        if type(coord) is bool or not isinstance(coord, (int, float)):
            raise ValueError(f"Ellipse: {label} coordinates must be numbers")
        out.append(float(coord))
    return tuple(out)


def _pack_f64(values):
    buf = array.array("d", values)
    view = (ctypes.c_double * len(buf)).from_buffer(buf)
    return buf, view


def _alloc_f64(count):
    buf = array.array("d", [_SENTINEL_F64]) * count
    view = (ctypes.c_double * count).from_buffer(buf)
    return buf, view


def _raise_for_code(code, out_buf):
    if any(v != _SENTINEL_F64 for v in out_buf):
        raise NativeEllipseAroundCurveError(
            "Ellipse AroundCurve native error modified output buffer"
        )
    if code == _ERR_NONFINITE:
        raise ValueError("Ellipse: AroundCurve inputs must be finite")
    if code == _ERR_DEGENERATE_TANGENT:
        raise ValueError("Ellipse: curve has a degenerate tangent at the selected point")
    if code == _ERR_AXIS1_ZERO_OR_COLLINEAR:
        raise ValueError(
            "Ellipse: first axis must have non-zero length perpendicular to the curve"
        )
    if code == _ERR_AXIS2_ZERO_OR_COLLINEAR:
        raise ValueError(
            "Ellipse: second axis must have non-zero length perpendicular to the curve and first axis"
        )
    raise NativeEllipseAroundCurveError(
        f"Ellipse AroundCurve native protocol failure ({code})"
    )


def curve_perp_frame(tangent, up_hint=(0.0, 0.0, 1.0)):
    """Compute right-handed orthonormal `(e1, e2, normal)` perpendicular to `tangent`."""
    global _native_calls
    t_vec = _vec3(tangent, "tangent")
    has_hint = up_hint is not None
    h_vec = _vec3(up_hint, "up_hint") if has_hint else ()

    frame_fn, _ = _bindings()
    _t_owner, t_ptr = _pack_f64(t_vec)
    if has_hint:
        _h_owner, h_ptr = _pack_f64(h_vec)
        h_len = 3
    else:
        _h_owner, h_ptr = None, None
        h_len = 0
    out_buf, out_ptr = _alloc_f64(_FRAME_OUT_LEN)

    try:
        code = frame_fn(t_ptr, 3, h_ptr, h_len, out_ptr, _FRAME_OUT_LEN)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeEllipseAroundCurveError(
            f"Ellipse AroundCurve native ABI call failed: {exc}"
        ) from exc

    if code != 0:
        _raise_for_code(code, out_buf)

    vals = tuple(float(out_buf[i]) for i in range(_FRAME_OUT_LEN))
    if not all(math.isfinite(v) for v in vals):
        raise NativeEllipseAroundCurveError("Ellipse AroundCurve native returned non-finite frame")
    _native_calls += 1
    return vals[0:3], vals[3:6], vals[6:9]


def solve_ellipse_around_curve(center, tangent, axis1_pick, axis2_pick_or_dist,
                               up_hint=(0.0, 0.0, 1.0)):
    """Project ellipse axes onto the plane perpendicular to `tangent` at `center`."""
    global _native_calls
    c_vec = _vec3(center, "center")
    t_vec = _vec3(tangent, "tangent")
    h_vec = _vec3(up_hint, "up_hint") if up_hint is not None else (0.0, 0.0, 0.0)
    a1_vec = _vec3(axis1_pick, "first axis")
    if type(axis2_pick_or_dist) is bool:
        raise ValueError("Ellipse: second axis must be a point or distance")
    if isinstance(axis2_pick_or_dist, (int, float)):
        has_dist = 1
        a2_vec = (0.0, 0.0, 0.0)
        a2_dist = float(axis2_pick_or_dist)
    else:
        has_dist = 0
        a2_vec = _vec3(axis2_pick_or_dist, "second axis")
        a2_dist = 0.0

    _, solve_fn = _bindings()
    packed_in = c_vec + t_vec + h_vec + a1_vec + a2_vec + (a2_dist,)
    _in_owner, in_ptr = _pack_f64(packed_in)
    out_buf, out_ptr = _alloc_f64(_SOLVE_OUT_LEN)

    try:
        code = solve_fn(in_ptr, _SOLVE_IN_LEN, has_dist, out_ptr, _SOLVE_OUT_LEN)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeEllipseAroundCurveError(
            f"Ellipse AroundCurve native ABI call failed: {exc}"
        ) from exc

    if code != 0:
        _raise_for_code(code, out_buf)

    vals = tuple(float(out_buf[i]) for i in range(_SOLVE_OUT_LEN))
    if not all(math.isfinite(v) for v in vals) or vals[18] <= 0.0 or vals[19] <= 0.0:
        raise NativeEllipseAroundCurveError("Ellipse AroundCurve native returned invalid solution")
    _native_calls += 1
    return AroundCurveSolution(
        center=vals[0:3],
        axis1=vals[3:6],
        axis2=vals[6:9],
        normal=vals[9:12],
        frame_e1=vals[12:15],
        frame_e2=vals[15:18],
        semi_a=vals[18],
        semi_b=vals[19],
    )


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
