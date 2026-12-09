"""Required Rust-backed UV domain validation and split planning for ``Split`` ``Isocurve``.

Python owns OCCT face parameter projection and exact B-Rep splitting, marshalling
UV domain bounds and picked (u, v) pairs via ctypes to ``narwhal_pure_core``.
No Python fallback implementation remains.
"""
from __future__ import annotations

import array
import ctypes
from dataclasses import dataclass
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_SPLIT_POINTS = 65_536

_DIR_U = 1
_DIR_V = 2
_DIR_BOTH = 3
_DIR_NAMES = {_DIR_U: "U", _DIR_V: "V", _DIR_BOTH: "Both"}

_OK = 0
_ERR_SHORT = 1
_ERR_INVALID_DIRECTION = 2
_ERR_INVALID_DOMAIN = 3
_ERR_NON_INTERIOR = 4
_ERR_OUT_OF_DOMAIN = 5
_ERR_INVALID = -1

_SENTINEL_U8 = 0xA5
_SENTINEL_LEN = 0xDEAD_BEEF
_SENTINEL_F64 = -9.87654321e200

_F64P = ctypes.POINTER(ctypes.c_double)
_U8P = ctypes.POINTER(ctypes.c_uint8)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeSplitIsocurveError(RuntimeError):
    """Required native Split Isocurve support is missing, stale, or invalid."""


@dataclass(frozen=True)
class IsocurveSplitPlan:
    direction: str
    u_params: tuple[float, ...]
    v_params: tuple[float, ...]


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
        raise NativeSplitIsocurveError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (
        Path(signature[1]).expanduser()
        if signature[0] == "env"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeSplitIsocurveError(
                    f"Split Isocurve native ABI mismatch: {path}"
                )
            fn = lib.narwhal_pure_core_plan_isocurve_split_v1
            fn.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_char_p,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _U8P,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeSplitIsocurveError(
                f"required Split Isocurve native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, fn, lib)
        return fn


def _pack_uv(uv_points):
    flat = []
    for pair in uv_points:
        if len(pair) != 2:
            raise ValueError("each UV point must be a (u, v) pair")
        flat.append(float(pair[0]))
        flat.append(float(pair[1]))
    if not flat:
        return None, None, 0
    if array.array("d").itemsize == 8:
        buf = array.array("d", flat)
        view = (ctypes.c_double * len(buf)).from_buffer(buf)
        return buf, view, len(flat) // 2
    view = (ctypes.c_double * len(flat))(*flat)
    return view, view, len(flat) // 2


def _alloc_f64(capacity):
    if capacity == 0:
        return None, None
    if array.array("d").itemsize == 8:
        buf = array.array("d", [_SENTINEL_F64]) * capacity
        view = (ctypes.c_double * capacity).from_buffer(buf)
        return buf, view
    buf = (ctypes.c_double * capacity)(*([_SENTINEL_F64] * capacity))
    return buf, buf


def plan_isocurve_split(
    u_domain,
    v_domain,
    direction,
    uv_points,
    *,
    u_period=0.0,
    v_period=0.0,
    param_tol=0.0,
) -> IsocurveSplitPlan:
    """Validate surface UV domain and plan sorted strict-interior isocurve parameters via Rust."""
    global _native_calls
    if len(u_domain) != 2 or len(v_domain) != 2:
        raise ValueError("Split Isocurve: surface UV domain must be (lo, hi)")
    if not isinstance(direction, str):
        raise ValueError("Split Isocurve: direction must be U, V, or Both")
    points = list(uv_points)
    if len(points) > _MAX_SPLIT_POINTS:
        raise ValueError(f"Split Isocurve: too many split points (max {_MAX_SPLIT_POINTS})")

    dir_bytes = direction.encode("utf-8")
    _uv_owner, uv_ptr, uv_count = _pack_uv(points)
    cap = max(1, uv_count)
    out_dir = ctypes.c_uint8(_SENTINEL_U8)
    u_buf, u_ptr = _alloc_f64(cap)
    v_buf, v_ptr = _alloc_f64(cap)
    u_len = ctypes.c_size_t(_SENTINEL_LEN)
    v_len = ctypes.c_size_t(_SENTINEL_LEN)

    fn = _binding()
    try:
        code = fn(
            float(u_domain[0]),
            float(u_domain[1]),
            float(v_domain[0]),
            float(v_domain[1]),
            float(u_period),
            float(v_period),
            float(param_tol),
            dir_bytes,
            len(dir_bytes),
            uv_ptr,
            uv_count,
            ctypes.byref(out_dir),
            u_ptr,
            cap,
            ctypes.byref(u_len),
            v_ptr,
            cap,
            ctypes.byref(v_len),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSplitIsocurveError(f"Split Isocurve native ABI call failed: {exc}") from exc

    if code == _ERR_SHORT:
        cap_u = int(u_len.value)
        cap_v = int(v_len.value)
        if not (0 <= cap_u <= _MAX_SPLIT_POINTS and 0 <= cap_v <= _MAX_SPLIT_POINTS):
            raise NativeSplitIsocurveError("Split Isocurve native returned invalid buffer size")
        u_buf, u_ptr = _alloc_f64(cap_u)
        v_buf, v_ptr = _alloc_f64(cap_v)
        out_dir = ctypes.c_uint8(_SENTINEL_U8)
        u_len = ctypes.c_size_t(_SENTINEL_LEN)
        v_len = ctypes.c_size_t(_SENTINEL_LEN)
        try:
            code = fn(
                float(u_domain[0]),
                float(u_domain[1]),
                float(v_domain[0]),
                float(v_domain[1]),
                float(u_period),
                float(v_period),
                float(param_tol),
                dir_bytes,
                len(dir_bytes),
                uv_ptr,
                uv_count,
                ctypes.byref(out_dir),
                u_ptr,
                cap_u,
                ctypes.byref(u_len),
                v_ptr,
                cap_v,
                ctypes.byref(v_len),
            )
        except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
            raise NativeSplitIsocurveError(
                f"Split Isocurve native ABI call failed: {exc}"
            ) from exc
    else:
        cap_u = cap_v = cap

    if code != _OK:
        if out_dir.value != _SENTINEL_U8:
            raise NativeSplitIsocurveError("Split Isocurve native error wrote out_direction")
        if u_buf is not None and any(x != _SENTINEL_F64 for x in u_buf):
            raise NativeSplitIsocurveError("Split Isocurve native error wrote out_u_params")
        if v_buf is not None and any(x != _SENTINEL_F64 for x in v_buf):
            raise NativeSplitIsocurveError("Split Isocurve native error wrote out_v_params")
        if u_len.value != _SENTINEL_LEN or v_len.value != _SENTINEL_LEN:
            raise NativeSplitIsocurveError("Split Isocurve native error wrote output lengths")
        if code == _ERR_INVALID_DIRECTION:
            raise ValueError(
                f"Split Isocurve: direction must be U, V, or Both (got {direction!r})"
            )
        if code == _ERR_INVALID_DOMAIN:
            raise ValueError("Split Isocurve: surface UV domain is invalid or degenerate")
        if code == _ERR_NON_INTERIOR:
            raise ValueError(
                "Split Isocurve: split point lies on a surface boundary; "
                "pick a point strictly inside the surface"
            )
        if code == _ERR_OUT_OF_DOMAIN:
            raise ValueError("Split Isocurve: split point lies outside the surface UV domain")
        raise NativeSplitIsocurveError(f"Split Isocurve native protocol failure ({code})")

    if out_dir.value not in _DIR_NAMES:
        raise NativeSplitIsocurveError(
            f"Split Isocurve native returned invalid direction code: {out_dir.value}"
        )
    count_u = int(u_len.value)
    count_v = int(v_len.value)
    if not (0 <= count_u <= cap_u and 0 <= count_v <= cap_v):
        raise NativeSplitIsocurveError("Split Isocurve native returned out-of-range counts")

    u_params = tuple(float(u_buf[i]) for i in range(count_u)) if count_u else ()
    v_params = tuple(float(v_buf[i]) for i in range(count_v)) if count_v else ()
    _native_calls += 1
    return IsocurveSplitPlan(
        direction=_DIR_NAMES[out_dir.value],
        u_params=u_params,
        v_params=v_params,
    )


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
