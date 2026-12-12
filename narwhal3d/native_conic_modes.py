"""Required Rust-backed solver for ``Conic`` ``Tangent`` and ``Perpendicular`` modes.

Python owns only curve lookup, marshalling 3D vectors via ctypes to
``narwhal_pure_core``, and building the exact rational quadratic NURBS curve.
No Python fallback solver exists.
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
_ERR_DEGENERATE_TANGENT = -2
_ERR_NO_APEX = -3
_ERR_INVALID_THROUGH_POINT = -4
_ERR_HYPERBOLA_END_ON_AXIS = -5
_ERR_SHORT = -6
_ERR_COINCIDENT_ENDS = -7

CONSTRAINT_TANGENT = 0
CONSTRAINT_PERPENDICULAR = 1

END_START = 0
END_END = 1

SHAPE_RHO = 0
SHAPE_THROUGH_POINT = 1

CONIC_KIND_CONIC = 0
CONIC_KIND_RHO_FROM_POINT = 1
CONIC_KIND_PARABOLA_VERTEX = 2
CONIC_KIND_PARABOLA_FOCUS = 3
CONIC_KIND_PARABOLA_THREE = 4
CONIC_KIND_PARABOLA_THROUGH_DIR = 5
CONIC_KIND_HYPERBOLA_CENTER = 6

_VALID_CONIC_KINDS = frozenset({
    CONIC_KIND_CONIC,
    CONIC_KIND_RHO_FROM_POINT,
    CONIC_KIND_PARABOLA_VERTEX,
    CONIC_KIND_PARABOLA_FOCUS,
    CONIC_KIND_PARABOLA_THREE,
    CONIC_KIND_PARABOLA_THROUGH_DIR,
    CONIC_KIND_HYPERBOLA_CENTER,
})

CONIC_FLAG_HALF = 1

_F64P = ctypes.POINTER(ctypes.c_double)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_SENTINEL = float("nan")

_lock = threading.Lock()
_cache = None
_native_calls = 0
_native_sample_calls = 0
_native_net_calls = 0


class NativeConicModesError(RuntimeError):
    """Required native Conic Tangent/Perpendicular support is missing, stale, or invalid."""


class HyperbolaEndOnAxis(ValueError):
    """The end lies on the center-focus axis; HyperbolaCmd returns silently."""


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
        raise NativeConicModesError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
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
                raise NativeConicModesError(
                    f"Conic modes native ABI mismatch: {path}"
                )
            fn = lib.narwhal_pure_core_conic_mode_solve_v1
            fn.argtypes = [
                ctypes.c_uint32,
                ctypes.c_uint32,
                _F64P,
                _F64P,
                _F64P,
                _F64P,
                _F64P,
                ctypes.c_uint32,
                ctypes.c_double,
                _F64P,
                _F64P,
                _F64P,
                _F64P,
            ]
            fn.restype = ctypes.c_int32
            sample_fn = lib.narwhal_pure_core_conic_sample_v1
            sample_fn.argtypes = [
                _F64P,
                ctypes.c_double,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
            ]
            sample_fn.restype = ctypes.c_int32
            net_fn = lib.narwhal_pure_core_conic_net_v1
            net_fn.argtypes = [
                ctypes.c_uint32,
                ctypes.c_uint32,
                _F64P,
                _F64P,
                _F64P,
                _F64P,
                ctypes.c_double,
                _F64P,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _U32P,
            ]
            net_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeConicModesError(
                f"required Conic modes native library missing or stale: {path}: {exc}"
            ) from exc
        triple = (fn, sample_fn, net_fn)
        _cache = (signature, triple, lib)
        return triple


def _vec3(value, label):
    try:
        x, y, z = float(value[0]), float(value[1]), float(value[2])
    except (TypeError, IndexError, ValueError) as exc:
        raise ValueError(f"{label} must be a 3D point or vector") from exc
    if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
        raise ValueError(f"{label} must have finite coordinates")
    return (ctypes.c_double * 3)(x, y, z)


def _constraint_code(mode):
    if mode in ("Tangent", "tangent", CONSTRAINT_TANGENT):
        return CONSTRAINT_TANGENT
    if mode in ("Perpendicular", "perpendicular", CONSTRAINT_PERPENDICULAR):
        return CONSTRAINT_PERPENDICULAR
    raise ValueError(f"unsupported conic constraint mode: {mode!r}")


def _end_code(end):
    if end in ("start", "Start", END_START):
        return END_START
    if end in ("end", "End", END_END):
        return END_END
    raise ValueError(f"unsupported conic constrained end: {end!r}")


def solve_conic_mode(
    constraint_mode,
    constrained_end,
    curve_point,
    curve_tangent,
    plane_normal,
    other_end,
    apex_guide,
    *,
    rho=None,
    through_point=None,
):
    """Solve a constrained rational quadratic Bezier conic via ``narwhal_pure_core``.

    Returns ``(p0, p1, p2, weights, solved_rho)`` where ``p0, p1, p2`` are
    3-tuples of floats, ``weights`` is ``(1.0, w, 1.0)``, and ``solved_rho`` is
    a float in ``(0, 1)``.
    """
    global _native_calls
    if (rho is None) == (through_point is None):
        raise ValueError("specify exactly one of rho or through_point")

    mode_code = _constraint_code(constraint_mode)
    end_code = _end_code(constrained_end)

    cp_buf = _vec3(curve_point, "curve_point")
    ct_buf = _vec3(curve_tangent, "curve_tangent")
    pn_buf = _vec3(plane_normal, "plane_normal")
    oe_buf = _vec3(other_end, "other_end")
    ag_buf = _vec3(apex_guide, "apex_guide")

    if rho is not None:
        try:
            rho_val = float(rho)
        except (TypeError, ValueError) as exc:
            raise ValueError("rho must be greater than 0 and less than 1") from exc
        if not (math.isfinite(rho_val) and 0.0 < rho_val < 1.0):
            raise ValueError("rho must be greater than 0 and less than 1")
        shape_code = SHAPE_RHO
        tp_ptr = None
    else:
        shape_code = SHAPE_THROUGH_POINT
        rho_val = 0.0
        tp_ptr = _vec3(through_point, "through_point")

    out_pts = (ctypes.c_double * 9)(*([_SENTINEL] * 9))
    out_w = (ctypes.c_double * 3)(*([_SENTINEL] * 3))
    out_rho = ctypes.c_double(_SENTINEL)

    fn, _sample_fn, _net_fn = _binding()
    status = fn(
        mode_code,
        end_code,
        cp_buf,
        ct_buf,
        pn_buf,
        oe_buf,
        ag_buf,
        shape_code,
        rho_val,
        tp_ptr,
        out_pts,
        out_w,
        ctypes.byref(out_rho),
    )
    _native_calls += 1

    if status == _OK:
        pts = tuple(float(out_pts[i]) for i in range(9))
        weights = (float(out_w[0]), float(out_w[1]), float(out_w[2]))
        solved_rho = float(out_rho.value)
        if not (
            all(math.isfinite(v) for v in pts)
            and all(math.isfinite(v) and v > 0.0 for v in weights)
            and math.isfinite(solved_rho)
            and 0.0 < solved_rho < 1.0
        ):
            raise NativeConicModesError("Conic modes native solver returned non-finite output")
        p0 = (pts[0], pts[1], pts[2])
        p1 = (pts[3], pts[4], pts[5])
        p2 = (pts[6], pts[7], pts[8])
        return p0, p1, p2, weights, solved_rho

    if status == _ERR_DEGENERATE_TANGENT:
        raise ValueError("selected curve has a degenerate tangent at the picked point")
    if status == _ERR_NO_APEX:
        raise ValueError("tangent rays are parallel, skew, or degenerate; no finite apex")
    if status == _ERR_INVALID_THROUGH_POINT:
        raise ValueError("the through point must lie in the conic plane inside the control triangle")
    if status == _ERR_INVALID:
        raise ValueError("invalid conic mode inputs or rho must be greater than 0 and less than 1")
    raise NativeConicModesError(f"Conic modes native solver returned unexpected status {status}")


def sample_conic(p0, p1, p2, weight, segments=64):
    """Sample a rational quadratic Bezier conic via ``narwhal_pure_core`` for live preview."""
    global _native_sample_calls
    if not isinstance(segments, int) or isinstance(segments, bool) or segments < 1:
        raise ValueError("segments must be a positive integer")
    try:
        w_val = float(weight)
    except (TypeError, ValueError) as exc:
        raise ValueError("weight must be finite and positive") from exc
    if not (math.isfinite(w_val) and w_val > 0.0):
        raise ValueError("weight must be finite and positive")
    c0 = _vec3(p0, "p0")
    c1 = _vec3(p1, "p1")
    c2 = _vec3(p2, "p2")
    ctrl = (ctypes.c_double * 9)(c0[0], c0[1], c0[2], c1[0], c1[1], c1[2], c2[0], c2[1], c2[2])
    count = segments + 1
    cap = count * 3
    out_buf = (ctypes.c_double * cap)(*([_SENTINEL] * cap))
    _solve_fn, sample_fn, _net_fn = _binding()
    status = sample_fn(ctrl, w_val, segments, out_buf, cap)
    _native_sample_calls += 1
    if status == _OK:
        pts = [
            (float(out_buf[3 * i]), float(out_buf[3 * i + 1]), float(out_buf[3 * i + 2]))
            for i in range(count)
        ]
        if not all(math.isfinite(c) for pt in pts for c in pt):
            raise NativeConicModesError("Conic modes native sampler returned non-finite output")
        return pts
    if status == _ERR_INVALID:
        raise ValueError("invalid conic preview sampling inputs")
    raise NativeConicModesError(f"Conic modes native sampler returned unexpected status {status}")


def conic_net(kind, p0, p1, p2, *, p3=None, scalar=0.0, half=False):
    """Compute an exact rational-quadratic control net and metadata via ``narwhal_pure_core``.

    Returns ``(homogeneous, knots, is_rational, vertex, focus, rho, a, b)``.
    """
    global _native_net_calls
    if not isinstance(kind, int) or isinstance(kind, bool) or kind not in _VALID_CONIC_KINDS:
        raise ValueError(f"unsupported conic net kind: {kind!r}")
    v0 = _vec3(p0, "p0")
    v1 = _vec3(p1, "p1")
    v2 = _vec3(p2, "p2")
    v3 = _vec3(p3, "p3") if p3 is not None else None
    try:
        scalar_val = float(scalar)
    except (TypeError, ValueError) as exc:
        raise ValueError("scalar parameter must be a finite number") from exc
    if not math.isfinite(scalar_val):
        raise ValueError("scalar parameter must be a finite number")

    flags = CONIC_FLAG_HALF if half else 0
    out_h = (ctypes.c_double * 12)(*([_SENTINEL] * 12))
    out_k = (ctypes.c_double * 4)(*([_SENTINEL] * 4))
    out_m = (ctypes.c_double * 9)(*([_SENTINEL] * 9))
    out_r = ctypes.c_uint32(0)

    _solve_fn, _sample_fn, net_fn = _binding()
    status = net_fn(
        int(kind),
        flags,
        v0,
        v1,
        v2,
        v3,
        scalar_val,
        out_h,
        12,
        out_k,
        4,
        out_m,
        9,
        ctypes.byref(out_r),
    )
    _native_net_calls += 1

    if status == _OK:
        homog = tuple(float(out_h[i]) for i in range(12))
        knots = tuple(float(out_k[i]) for i in range(4))
        meta = tuple(float(out_m[i]) for i in range(9))
        if not (
            all(math.isfinite(v) for v in homog)
            and all(math.isfinite(v) for v in knots)
            and all(math.isfinite(v) for v in meta)
            and homog[3] > 0.0
            and homog[7] > 0.0
            and homog[11] > 0.0
        ):
            raise NativeConicModesError("Conic net native solver returned non-finite output")
        is_rational = bool(out_r.value)
        vertex = (meta[0], meta[1], meta[2])
        focus = (meta[3], meta[4], meta[5])
        return homog, knots, is_rational, vertex, focus, meta[6], meta[7], meta[8]

    if status == _ERR_HYPERBOLA_END_ON_AXIS:
        raise HyperbolaEndOnAxis("end must lie off the center-focus axis")
    if status == _ERR_COINCIDENT_ENDS:
        raise ValueError("start and end must be different")
    if status == _ERR_INVALID_THROUGH_POINT:
        raise ValueError("the through point must lie in the conic plane inside the control triangle")
    if status == _ERR_INVALID:
        raise ValueError("invalid conic, parabola, or hyperbola inputs")
    raise NativeConicModesError(f"Conic net native solver returned unexpected status {status}")


def native_calls():
    """Return the number of native ``narwhal_pure_core_conic_mode_solve_v1`` calls."""
    return _native_calls


def native_sample_calls():
    """Return the number of native ``narwhal_pure_core_conic_sample_v1`` calls."""
    return _native_sample_calls


def native_net_calls():
    """Return the number of native ``narwhal_pure_core_conic_net_v1`` calls."""
    return _native_net_calls


def reset_cache():
    """Clear the cached native library handle (for test isolation)."""
    global _cache
    with _lock:
        _cache = None
