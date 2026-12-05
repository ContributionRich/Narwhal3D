"""Chained cubic Bézier handles materialized as one C1 NURBS curve."""
from __future__ import annotations

import array
import ctypes as C
import math
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
_MAX_OUTPUT_DOUBLES = 450_003
_lock = threading.Lock()
_cache = None
_native_calls = 0


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _binding():
    global _cache
    explicit = os.environ.get(_ENV)
    key = explicit or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    path = Path(explicit).expanduser() if explicit else Path(__file__).resolve().parent / "native" / _library_name()
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = C.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], C.c_uint32
            if ver() != 1:
                raise RuntimeError("required HandleCurve native ABI version mismatch")
            dp, up = C.POINTER(C.c_double), C.POINTER(C.c_uint64)
            fn = lib.narwhal_pure_core_handlecurve_plan_v1
            fn.argtypes = [dp, C.c_size_t, C.c_ubyte, dp, C.c_size_t, dp, C.c_size_t, up, up, up]
            fn.restype = C.c_int32
        except (AttributeError, OSError) as exc:
            raise RuntimeError(f"required HandleCurve native library missing or stale: {path}: {exc}") from exc
        _cache = key, fn
        return fn


def plan_handle_curve(values, closed=False):
    """Return ``(controls, knots, segments)`` computed by Rust (fail-closed, no fallback)."""
    global _native_calls
    fn = _binding()
    pts = [tuple(map(float, p)) for p in values]
    if len(pts) < 4 or len(pts) % 2:
        raise ValueError("pick a handle for every curve point")
    if any(len(p) != 3 for p in pts):
        raise ValueError("handle curve points must contain three coordinates")
    flat = array.array("d", (c for p in pts for c in p))
    in_view = (C.c_double * len(flat)).from_buffer(flat)
    n_ctrl, n_knot, n_seg = C.c_uint64(0), C.c_uint64(0), C.c_uint64(0)
    closed_flag = 1 if closed else 0
    try:
        rc = fn(in_view, len(pts), closed_flag, None, 0, None, 0,
                C.byref(n_ctrl), C.byref(n_knot), C.byref(n_seg))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise RuntimeError(f"HandleCurve native size query failed: {exc}") from exc
    if rc == -4:
        raise ValueError("handle curve points must be finite")
    if rc == -2:
        # Count < 4 and odd counts are refused above, so the native input refusal
        # can only be the 100,000-point (50,000 pair) cap in Rust MAX_POINTS.
        raise ValueError("too many points (limit 50,000 anchor/handle pairs)")
    nc, nk, ns = int(n_ctrl.value), int(n_knot.value), int(n_seg.value)
    if (rc != -3 or ns < 1 or nc > _MAX_OUTPUT_DOUBLES or nk > _MAX_OUTPUT_DOUBLES
            or nc != 3 * (3 * ns + 1) or nk != 3 * ns + 3):
        raise RuntimeError(f"HandleCurve native size protocol failure: {rc}")
    controls = array.array("d", [0.0]) * nc
    knots = array.array("d", [0.0]) * nk
    c_view = (C.c_double * nc).from_buffer(controls)
    k_view = (C.c_double * nk).from_buffer(knots)
    try:
        rc = fn(in_view, len(pts), closed_flag, c_view, nc, k_view, nk,
                C.byref(n_ctrl), C.byref(n_knot), C.byref(n_seg))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise RuntimeError(f"HandleCurve native call failed: {exc}") from exc
    if rc == -4:
        raise ValueError("handle curve points must be finite")
    if (rc != 0 or int(n_ctrl.value) != nc or int(n_knot.value) != nk or int(n_seg.value) != ns
            or any(not math.isfinite(x) for x in controls) or any(not math.isfinite(x) for x in knots)):
        raise RuntimeError(f"HandleCurve native protocol failure: {rc}")
    used_knots = tuple(knots)
    if used_knots != tuple(sorted(used_knots)) or used_knots[:3] != (0.0, 0.0, 0.0) or used_knots[-3:] != (1.0, 1.0, 1.0):
        raise RuntimeError("HandleCurve native returned an invalid knot vector")
    _native_calls += 1
    return tuple(zip(controls[0::3], controls[1::3], controls[2::3])), used_knots, ns


def make_handle_curve(values, closed=False):
    import rhino3dm as r3
    controls, knots, _segments = plan_handle_curve(values, closed=closed)
    curve = r3.NurbsCurve(3, False, 4, len(controls))
    for i, p in enumerate(controls):
        curve.Points[i] = r3.Point4d(*p, 1.0)
    for i, knot in enumerate(knots):
        curve.Knots[i] = knot
    if not curve.IsValid:
        raise ValueError("handle curve construction produced an invalid NURBS")
    return curve


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
