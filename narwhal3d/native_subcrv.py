"""Required Rust-backed ``SubCrv`` domain/interval normalization and NURBS trim.

Python owns SDK object picking/wrapping (`WholeCurvePick`, `r3.Curve.Trim`,
`r3.PolyCurve` seam joining) and command prompts; Rust (`native/pure_core/src/subcrv.rs`)
owns all interval normalization, coincidence/out-of-domain validation,
closed-curve seam/wrap planning, and exact NURBS trim math. No Python fallback
exists when the native library is missing, stale, or refuses an input.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_SUBCRV_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"

MODE_SHORTEST = 0
MODE_DIRECT = 1
MODE_WRAP = 2
MODE_SIDE_PARAM = 3

_OK = 0
_ERR_SHORT = 1
_ERR_ABI = -1
_ERR_DOMAIN = -2
_ERR_OUT_OF_DOMAIN = -3
_ERR_COINCIDENT = -4
_ERR_MODE = -5

_SENTINEL_F64 = -9.87654321e200
_SENTINEL_U8 = 0xAA
_SENTINEL_LEN = 0xDEAD_BEEF

_DP = ctypes.POINTER(ctypes.c_double)
_U8P = ctypes.POINTER(ctypes.c_ubyte)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeSubCrvError(RuntimeError):
    """Required native SubCrv library is missing, stale, or failed ABI checks."""


class SubCrvInputError(ValueError):
    """Invalid or refused SubCrv parameter interval or mode."""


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
        raise NativeSubCrvError(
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
            core_ver = lib.narwhal_pure_core_abi_version
            core_ver.argtypes, core_ver.restype = [], ctypes.c_uint32
            if core_ver() != _ABI_VERSION:
                raise NativeSubCrvError(f"SubCrv native core ABI mismatch: {path}")
            sub_ver = lib.narwhal_pure_core_subcrv_abi_version
            sub_ver.argtypes, sub_ver.restype = [], ctypes.c_uint32
            if sub_ver() != _SUBCRV_ABI_VERSION:
                raise NativeSubCrvError(f"SubCrv native ABI version mismatch: {path}")

            plan_fn = lib.narwhal_pure_core_subcrv_plan
            plan_fn.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_ubyte,
                ctypes.c_uint32,
                ctypes.c_double,
                _DP,
                ctypes.c_size_t,
                _SIZEP,
                _U8P,
            ]
            plan_fn.restype = ctypes.c_int32

            trim_fn = lib.narwhal_pure_core_subcrv_trim_nurbs
            trim_fn.argtypes = [
                ctypes.c_size_t,
                _DP,
                ctypes.c_size_t,
                _DP,
                ctypes.c_size_t,
                ctypes.c_ubyte,
                ctypes.c_double,
                ctypes.c_double,
                _DP,
                ctypes.c_size_t,
                _SIZEP,
                _DP,
                ctypes.c_size_t,
                _SIZEP,
            ]
            trim_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeSubCrvError(
                f"required SubCrv native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, plan_fn, trim_fn, lib)
        return plan_fn, trim_fn


def available():
    """True when the required Rust SubCrv ABI is loadable and matches version."""
    try:
        _bindings()
        return True
    except NativeSubCrvError:
        return False


def _as_float(value, label):
    if isinstance(value, bool):
        raise SubCrvInputError(f"SubCrv: {label} must be a number, not bool")
    try:
        return float(value)
    except (TypeError, ValueError) as exc:
        raise SubCrvInputError(f"SubCrv: invalid {label}: {value!r}") from exc


def _raise_for_code(code):
    if code == _ERR_DOMAIN:
        raise SubCrvInputError(
            "SubCrv: curve domain, epsilon, and parameters must be finite and non-degenerate"
        )
    if code == _ERR_OUT_OF_DOMAIN:
        raise SubCrvInputError("SubCrv: picked parameter is outside the curve domain")
    if code == _ERR_COINCIDENT:
        raise SubCrvInputError("SubCrv: start and end points coincide on the curve")
    if code == _ERR_MODE:
        raise SubCrvInputError("SubCrv: invalid closed-curve wrap mode or side parameter")
    raise NativeSubCrvError(f"SubCrv native protocol failure ({code})")


def plan_interval(
    t_min,
    t_max,
    t0,
    t1,
    *,
    closed=False,
    eps=0.0,
    mode=MODE_SHORTEST,
    side_t=0.0,
):
    """Normalize `[t0, t1]` in `[t_min, t_max]` via Rust and return `(wrapped, intervals)`."""
    global _native_calls
    if type(closed) is not bool:
        raise SubCrvInputError("SubCrv: closed must be a bool")
    if type(mode) is bool or not isinstance(mode, int) or mode < 0:
        raise SubCrvInputError(f"SubCrv: invalid mode {mode!r}")

    f_min = _as_float(t_min, "t_min")
    f_max = _as_float(t_max, "t_max")
    f_t0 = _as_float(t0, "t0")
    f_t1 = _as_float(t1, "t1")
    f_eps = _as_float(eps, "eps")
    f_side = _as_float(side_t, "side_t")

    plan_fn, _ = _bindings()
    out_buf = array.array("d", [_SENTINEL_F64] * 4)
    out_ptr = (ctypes.c_double * 4).from_buffer(out_buf)
    needed = ctypes.c_size_t(_SENTINEL_LEN)
    wrapped = ctypes.c_ubyte(_SENTINEL_U8)

    try:
        code = plan_fn(
            f_min,
            f_max,
            f_t0,
            f_t1,
            f_eps,
            1 if closed else 0,
            mode,
            f_side,
            out_ptr,
            4,
            ctypes.byref(needed),
            ctypes.byref(wrapped),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSubCrvError(f"SubCrv native ABI call failed: {exc}") from exc

    if code != _OK:
        if any(v != _SENTINEL_F64 for v in out_buf) or wrapped.value != _SENTINEL_U8:
            raise NativeSubCrvError("SubCrv native error wrote output buffers")
        if code < 0 and needed.value != _SENTINEL_LEN:
            raise NativeSubCrvError("SubCrv native error wrote output count")
        _raise_for_code(code)

    count = needed.value
    if count not in (2, 4) or wrapped.value not in (0, 1):
        raise NativeSubCrvError(
            f"SubCrv native returned invalid plan shape: count={count}, wrapped={wrapped.value}"
        )
    intervals = [
        (float(out_buf[2 * i]), float(out_buf[2 * i + 1]))
        for i in range(count // 2)
    ]
    for a, b in intervals:
        if not (math.isfinite(a) and math.isfinite(b) and a < b):
            raise NativeSubCrvError(f"SubCrv native returned invalid interval {(a, b)!r}")
    _native_calls += 1
    return wrapped.value == 1, intervals


def trim_nurbs_arrays(order, knots, cvs, rational, t0, t1):
    """Exact Rust NURBS trim (`nurbs_trim::Curve::trim`), returning `(knots, cvs)`."""
    global _native_calls
    if type(order) is bool or not isinstance(order, int) or order < 2:
        raise SubCrvInputError(f"SubCrv: invalid NURBS order {order!r}")
    if type(rational) is not bool:
        raise SubCrvInputError("SubCrv: rational must be a bool")

    in_knots = array.array("d", (float(k) for k in knots))
    in_cvs = array.array("d", (float(v) for v in cvs))
    if len(in_cvs) % 4 != 0:
        raise SubCrvInputError("SubCrv: homogeneous CVs length must be a multiple of 4")
    cv_count = len(in_cvs) // 4

    c_knots = (ctypes.c_double * len(in_knots)).from_buffer(in_knots) if in_knots else None
    c_cvs = (ctypes.c_double * len(in_cvs)).from_buffer(in_cvs) if in_cvs else None
    f_t0 = _as_float(t0, "t0")
    f_t1 = _as_float(t1, "t1")

    _, trim_fn = _bindings()
    k_need = ctypes.c_size_t(_SENTINEL_LEN)
    c_need = ctypes.c_size_t(_SENTINEL_LEN)

    try:
        code = trim_fn(
            order,
            c_knots,
            len(in_knots),
            c_cvs,
            cv_count,
            1 if rational else 0,
            f_t0,
            f_t1,
            None,
            0,
            ctypes.byref(k_need),
            None,
            0,
            ctypes.byref(c_need),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSubCrvError(f"SubCrv trim size query failed: {exc}") from exc

    if code not in (_OK, _ERR_SHORT):
        _raise_for_code(code)

    kn = int(k_need.value)
    cn = int(c_need.value)
    if kn == 0 or cn == 0 or cn % 4 != 0:
        raise NativeSubCrvError(f"SubCrv trim returned invalid output sizes ({kn}, {cn})")

    out_k = array.array("d", bytes(8 * kn))
    out_c = array.array("d", bytes(8 * cn))
    code = trim_fn(
        order,
        c_knots,
        len(in_knots),
        c_cvs,
        cv_count,
        1 if rational else 0,
        f_t0,
        f_t1,
        (ctypes.c_double * kn).from_buffer(out_k),
        kn,
        ctypes.byref(k_need),
        (ctypes.c_double * cn).from_buffer(out_c),
        cn,
        ctypes.byref(c_need),
    )
    if code != _OK:
        _raise_for_code(code)
    _native_calls += 1
    return list(out_k), list(out_c)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
