"""Required native geometry solvers for Circle AroundCurve, FitPoints, and Orientation.

Python owns ctypes marshalling and error reporting only; all orthonormal frame
construction and 3D circle least-squares fitting run in Rust (`native/pure_core`).
No silent Python fallback exists when the native library is missing, stale, or
refuses degenerate input.
"""
from __future__ import annotations

import array
import ctypes as C
import math
import os
from pathlib import Path
import sys
import threading
from typing import NamedTuple


class NativeCircleModesError(RuntimeError):
    """Missing/stale native library or invalid native protocol."""


class CircleModesInputError(ValueError):
    """Explicit refusal for malformed, non-finite, or degenerate circle-mode input."""


class CircleFrame(NamedTuple):
    center: tuple[float, float, float]
    xaxis: tuple[float, float, float]
    yaxis: tuple[float, float, float]
    zaxis: tuple[float, float, float]


class CircleFit(NamedTuple):
    center: tuple[float, float, float]
    xaxis: tuple[float, float, float]
    yaxis: tuple[float, float, float]
    zaxis: tuple[float, float, float]
    radius: float
    max_deviation: float


_ERR_MESSAGES = {
    -2: "coordinates must be finite numbers",
    -3: "curve tangent is degenerate (zero length)",
    -4: "normal direction point must be distinct from the circle center",
    -5: "at least 3 points are required to fit a circle",
    -6: "points are collinear or coincident, so no circle can be fit",
    -7: "fitted circle has a non-positive radius",
    -8: "too many points supplied to fit a circle",
}

_D = C.POINTER(C.c_double)
_cache = None
_lock = threading.Lock()
_native_calls = 0


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _bindings():
    global _cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    path = (Path(key).expanduser() if key != "<packaged>"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativeCircleModesError("required circle_modes ABI version mismatch")

            around_fn = lib.narwhal_pure_core_circle_around_curve_frame_v1
            around_fn.argtypes = [_D, _D, _D]
            around_fn.restype = C.c_int32

            orient_fn = lib.narwhal_pure_core_circle_orientation_frame_v1
            orient_fn.argtypes = [_D, _D, _D]
            orient_fn.restype = C.c_int32

            fit_fn = lib.narwhal_pure_core_circle_fit_points_v1
            fit_fn.argtypes = [_D, C.c_size_t, _D]
            fit_fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativeCircleModesError(
                f"required pure_core library missing or stale: {path}: {exc}"
            ) from exc
        _cache = key, (around_fn, orient_fn, fit_fn)
        return _cache[1]


def _point(p) -> tuple[float, float, float]:
    try:
        if hasattr(p, "X") and hasattr(p, "Y") and hasattr(p, "Z"):
            return (float(p.X), float(p.Y), float(p.Z))
        vals = tuple(p)
        if len(vals) != 3:
            raise CircleModesInputError("point must contain exactly three coordinates")
        return (float(vals[0]), float(vals[1]), float(vals[2]))
    except CircleModesInputError:
        raise
    except (TypeError, ValueError, OverflowError) as exc:
        raise CircleModesInputError("point must contain three real coordinates") from exc


def _raise_for_code(code: int) -> None:
    if code == 0:
        return
    msg = _ERR_MESSAGES.get(code)
    if msg is not None:
        raise CircleModesInputError(msg)
    raise NativeCircleModesError(f"native circle_modes protocol error {code}")


def _unpack_frame(buf) -> CircleFrame:
    if not all(math.isfinite(v) for v in buf[:12]):
        raise NativeCircleModesError("native circle_modes returned non-finite frame")
    return CircleFrame(
        center=(buf[0], buf[1], buf[2]),
        xaxis=(buf[3], buf[4], buf[5]),
        yaxis=(buf[6], buf[7], buf[8]),
        zaxis=(buf[9], buf[10], buf[11]),
    )


def around_curve_frame(center, tangent) -> CircleFrame:
    """Compute a right-handed orthonormal frame perpendicular to `tangent` at `center`."""
    global _native_calls
    around_fn = _bindings()[0]
    c = _point(center)
    t = _point(tangent)
    c_buf = (C.c_double * 3)(*c)
    t_buf = (C.c_double * 3)(*t)
    out = (C.c_double * 12)()
    code = around_fn(c_buf, t_buf, out)
    _raise_for_code(code)
    _native_calls += 1
    return _unpack_frame(out)


def orientation_frame(center, normal_point) -> CircleFrame:
    """Compute a right-handed orthonormal frame at `center` with normal `normal_point - center`."""
    global _native_calls
    orient_fn = _bindings()[1]
    c = _point(center)
    n = _point(normal_point)
    c_buf = (C.c_double * 3)(*c)
    n_buf = (C.c_double * 3)(*n)
    out = (C.c_double * 12)()
    code = orient_fn(c_buf, n_buf, out)
    _raise_for_code(code)
    _native_calls += 1
    return _unpack_frame(out)


def fit_points(points) -> CircleFit:
    """Fit a least-squares 3D circle to `points` (>= 3 non-collinear 3D points)."""
    global _native_calls
    fit_fn = _bindings()[2]
    pts = [_point(p) for p in points]
    count = len(pts)
    if count < 3:
        raise CircleModesInputError(_ERR_MESSAGES[-5])
    flat = array.array("d", (coord for p in pts for coord in p))
    c_pts = (C.c_double * len(flat)).from_buffer(flat)
    out = (C.c_double * 14)()
    code = fit_fn(c_pts, count, out)
    _raise_for_code(code)
    frame = _unpack_frame(out)
    radius, max_dev = float(out[12]), float(out[13])
    if not (math.isfinite(radius) and math.isfinite(max_dev) and radius > 0.0 and max_dev >= 0.0):
        raise NativeCircleModesError("native circle_modes returned invalid fit metrics")
    _native_calls += 1
    return CircleFit(
        center=frame.center,
        xaxis=frame.xaxis,
        yaxis=frame.yaxis,
        zaxis=frame.zaxis,
        radius=radius,
        max_deviation=max_dev,
    )
