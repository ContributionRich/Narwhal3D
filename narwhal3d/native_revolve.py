"""Required Rust-backed profile-join planning for ``bridge.make_revolve``.

The Revolve command's steps, options and angles run in ``command_core`` (#52); this
binding only marshals the profile's join tangents and points, which the host reads
through rhino3dm, to ``narwhal_pure_core`` without any Python fallback.
"""
from __future__ import annotations

import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_REVOLVE_OPTIONS_ABI = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_SENTINEL_U8 = 0xA5
_SENTINEL_LEN = 0xDEAD_BEEF
_MAX_REVOLVE_JOINS = 20_000

_U8P = ctypes.POINTER(ctypes.c_uint8)
_F64P = ctypes.POINTER(ctypes.c_double)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeRevolveError(RuntimeError):
    """Required native Revolve options library is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeRevolveError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0


def _bindings():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[2], _cache[3]
    path = (
        Path(signature[1]).expanduser()
        if signature[0] == "env"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[2], _cache[3]
        try:
            lib = ctypes.CDLL(str(path))
            core_abi = lib.narwhal_pure_core_abi_version
            core_abi.argtypes, core_abi.restype = [], ctypes.c_uint32
            revolve_abi = lib.narwhal_pure_core_revolve_options_abi
            revolve_abi.argtypes, revolve_abi.restype = [], ctypes.c_uint32
            if core_abi() != _ABI_VERSION or revolve_abi() != _REVOLVE_OPTIONS_ABI:
                raise NativeRevolveError(f"Revolve native ABI mismatch: {path}")

            plan_merges_fn = lib.narwhal_pure_core_revolve_plan_tangent_merges
            plan_merges_fn.argtypes = [
                _F64P,
                ctypes.c_size_t,
                ctypes.c_double,
                ctypes.c_uint8,
                _U8P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            plan_merges_fn.restype = ctypes.c_int32

            pole_fn = lib.narwhal_pure_core_revolve_clear_pole_merges
            pole_fn.argtypes = [_F64P, ctypes.c_size_t, _F64P, ctypes.c_double, _U8P]
            pole_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeRevolveError(
                f"required Revolve native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, lib, plan_merges_fn, pole_fn)
        return plan_merges_fn, pole_fn


def plan_tangent_merges(
    join_tangents,
    *,
    angle_tolerance_rad: float = math.pi / 180.0,
    split_at_tangents: bool = False,
) -> list[bool]:
    """Classify polycurve joins via Rust ``narwhal_pure_core`` and decide which merge."""
    global _native_calls
    if not isinstance(split_at_tangents, bool):
        raise ValueError("Revolve: SplitAtTangents must be a boolean")
    tol_val = float(angle_tolerance_rad)
    pairs = list(join_tangents)
    n = len(pairs)
    if n > _MAX_REVOLVE_JOINS:
        raise ValueError(f"Revolve: too many profile joins ({n} > {_MAX_REVOLVE_JOINS})")

    plan_merges_fn, _ = _bindings()
    flat = []
    for t_prev, t_next in pairs:
        if len(t_prev) != 3 or len(t_next) != 3:
            raise ValueError("Revolve: each join tangent pair must contain two 3D vectors")
        flat.extend(float(v) for v in t_prev)
        flat.extend(float(v) for v in t_next)

    in_buf = (ctypes.c_double * len(flat))(*flat) if flat else None
    out_merge = (ctypes.c_uint8 * n)(*([_SENTINEL_U8] * n)) if n else None
    out_len = ctypes.c_size_t(_SENTINEL_LEN)

    try:
        code = int(
            plan_merges_fn(
                in_buf,
                n,
                tol_val,
                1 if split_at_tangents else 0,
                out_merge,
                n,
                ctypes.byref(out_len),
            )
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeRevolveError(f"Revolve native tangent-merge ABI call failed: {exc}") from exc

    _native_calls += 1
    if code == 2:
        if (n and any(out_merge[i] != _SENTINEL_U8 for i in range(n))) or (
            out_len.value != _SENTINEL_LEN
        ):
            raise NativeRevolveError("Revolve native tangent-merge error wrote output buffers")
        raise ValueError("Revolve: angle tolerance must be finite and in [0, pi] radians")
    if code != 0:
        if (n and any(out_merge[i] != _SENTINEL_U8 for i in range(n))) or (
            code == -1 and out_len.value != _SENTINEL_LEN
        ):
            raise NativeRevolveError("Revolve native tangent-merge failure wrote output buffers")
        raise NativeRevolveError(f"Revolve native tangent-merge planning failed ({code})")
    if out_len.value != n:
        raise NativeRevolveError(
            f"Revolve native tangent-merge returned unexpected count {out_len.value} (expected {n})"
        )
    result = []
    for i in range(n):
        v = int(out_merge[i])
        if v not in (0, 1):
            raise NativeRevolveError(f"Revolve native tangent-merge returned invalid flag {v}")
        result.append(v == 1)
    return result


def clear_pole_merges(merge_flags, join_points, axis_p1, axis_p2, *, tolerance=1e-7):
    """Clear the merge flag at every join ON the revolve axis, via Rust (BH-0010).

    A joint on the axis is a pole of the revolved surface; merged across it, the
    pole lands inside one face and OCCT refuses the revolve.
    """
    global _native_calls
    flags = [bool(f) for f in merge_flags]
    points = list(join_points)
    n = len(flags)
    if len(points) != n:
        raise ValueError("Revolve: one join point is required per merge flag")
    if n > _MAX_REVOLVE_JOINS:
        raise ValueError(f"Revolve: too many profile joins ({n} > {_MAX_REVOLVE_JOINS})")
    if n == 0:
        return flags
    _, pole_fn = _bindings()
    flat = [float(v) for p in points for v in p]
    if len(flat) != 3 * n:
        raise ValueError("Revolve: each join point must be a 3D point")
    axis = [float(v) for v in (*axis_p1, *axis_p2)]
    in_buf = (ctypes.c_double * len(flat))(*flat)
    axis_buf = (ctypes.c_double * 6)(*axis)
    inout = (ctypes.c_uint8 * n)(*(1 if f else 0 for f in flags))
    try:
        code = int(pole_fn(in_buf, n, axis_buf, float(tolerance), inout))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeRevolveError(f"Revolve native pole-merge ABI call failed: {exc}") from exc
    _native_calls += 1
    if code == 2:
        raise ValueError("Revolve: the axis is degenerate or a join point is not finite")
    if code != 0:
        raise NativeRevolveError(f"Revolve native pole-merge planning failed ({code})")
    return [int(inout[i]) == 1 for i in range(n)]
