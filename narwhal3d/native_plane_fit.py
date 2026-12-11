"""Required native orthogonal least-squares plane fitter for `PlaneThroughPt`.

Python owns ctypes marshalling and error reporting only; all point deduplication,
scatter-matrix Jacobi eigen-decomposition, rank checks, and projected bounding
rectangle computation run in Rust (`native/pure_core/src/plane_fit.rs`).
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


class NativePlaneFitError(RuntimeError):
    """Missing/stale native library or invalid native protocol."""


class PlaneFitInputError(ValueError):
    """Explicit refusal for malformed, non-finite, or degenerate point input."""


class PlaneFit(NamedTuple):
    centroid: tuple[float, float, float]
    xaxis: tuple[float, float, float]
    yaxis: tuple[float, float, float]
    normal: tuple[float, float, float]
    corners: tuple[
        tuple[float, float, float],
        tuple[float, float, float],
        tuple[float, float, float],
        tuple[float, float, float],
    ]


_ERR_MESSAGES = {
    -2: "coordinates must be finite numbers",
    -3: "at least three distinct point objects are required",
    -4: "points are collinear or coincident, so no plane can be fit",
    -5: "too many points supplied to fit a plane",
}

_D = C.POINTER(C.c_double)
_cache = None
_lock = threading.Lock()
_native_calls = 0


def _library_name() -> str:
    return "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"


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
                raise NativePlaneFitError("required plane_fit ABI version mismatch")

            fit_fn = lib.narwhal_pure_core_plane_fit_points_v1
            fit_fn.argtypes = [_D, C.c_size_t, _D]
            fit_fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePlaneFitError(
                f"required pure_core library missing or stale: {path}: {exc}"
            ) from exc
        _cache = key, fit_fn
        return _cache[1]


def _point(p) -> tuple[float, float, float]:
    try:
        if hasattr(p, "X") and hasattr(p, "Y") and hasattr(p, "Z"):
            return (float(p.X), float(p.Y), float(p.Z))
        vals = tuple(p)
        if len(vals) != 3:
            raise PlaneFitInputError("point must contain exactly three coordinates")
        return (float(vals[0]), float(vals[1]), float(vals[2]))
    except PlaneFitInputError:
        raise
    except (TypeError, ValueError, OverflowError) as exc:
        raise PlaneFitInputError("point must contain three real coordinates") from exc


def _raise_for_code(code: int) -> None:
    if code == 0:
        return
    msg = _ERR_MESSAGES.get(code)
    if msg is not None:
        raise PlaneFitInputError(msg)
    raise NativePlaneFitError(f"native plane_fit protocol error {code}")


def fit_plane(points) -> PlaneFit:
    """Fit an orthogonal least-squares plane and bounding rectangle through 3D points."""
    global _native_calls
    fit_fn = _bindings()
    flat = array.array("d")
    count = 0
    for p in points:
        x, y, z = _point(p)
        flat.append(x)
        flat.append(y)
        flat.append(z)
        count += 1
    out = (C.c_double * 24)()
    if count == 0:
        code = fit_fn(None, 0, out)
    else:
        buf = (C.c_double * len(flat)).from_buffer(flat)
        code = fit_fn(buf, count, out)
    _raise_for_code(code)
    if not all(math.isfinite(v) for v in out):
        raise NativePlaneFitError("native plane_fit returned non-finite output")
    _native_calls += 1
    return PlaneFit(
        centroid=(out[0], out[1], out[2]),
        xaxis=(out[3], out[4], out[5]),
        yaxis=(out[6], out[7], out[8]),
        normal=(out[9], out[10], out[11]),
        corners=(
            (out[12], out[13], out[14]),
            (out[15], out[16], out[17]),
            (out[18], out[19], out[20]),
            (out[21], out[22], out[23]),
        ),
    )
