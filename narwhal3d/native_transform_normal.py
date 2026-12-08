"""Required Rust-backed surface-normal axis and displacement math for transform commands.

Python owns only extracting surface points/normals via ``rhino3dm``/``nearest``
and marshalling via ctypes to ``narwhal_pure_core``. No Python math fallback
exists.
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
_F64P = ctypes.POINTER(ctypes.c_double)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeTransformNormalError(RuntimeError):
    """Required native transform-normal support is missing, stale, or invalid."""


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
        raise NativeTransformNormalError(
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
                raise NativeTransformNormalError(
                    f"transform-normal native ABI mismatch: {path}"
                )
            axis_fn = lib.narwhal_pure_core_surface_normal_axis_v1
            axis_fn.argtypes = [_F64P, _F64P, ctypes.c_uint8, _F64P, _F64P]
            axis_fn.restype = ctypes.c_int32

            dist_fn = lib.narwhal_pure_core_normal_displacement_distance_v1
            dist_fn.argtypes = [_F64P, ctypes.c_double, _F64P]
            dist_fn.restype = ctypes.c_int32

            point_fn = lib.narwhal_pure_core_normal_displacement_point_v1
            point_fn.argtypes = [_F64P, _F64P, _F64P, _F64P]
            point_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeTransformNormalError(
                f"required transform-normal native library missing or stale: {path}: {exc}"
            ) from exc
        fns = (axis_fn, dist_fn, point_fn)
        _cache = (signature, fns, lib)
        return fns


def _pack3(vec, name):
    try:
        vals = tuple(float(c) for c in vec)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"{name} must be a 3D vector") from exc
    if len(vals) != 3 or not all(math.isfinite(c) for c in vals):
        raise ValueError(f"{name} must be a finite 3D vector")
    return (ctypes.c_double * 3)(*vals)


def _unpack3(buf, label):
    vals = (float(buf[0]), float(buf[1]), float(buf[2]))
    if not all(math.isfinite(c) for c in vals):
        raise NativeTransformNormalError(f"native {label} returned non-finite coordinates")
    return vals


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0


def surface_normal_axis(origin, raw_normal, flip=False):
    """Return ``(unit_normal, axis_end)`` for a surface normal at ``origin``.

    Raises ``ValueError`` if inputs are non-finite or the normal is degenerate,
    and ``NativeTransformNormalError`` if the required native library is
    unavailable or stale.
    """
    global _native_calls
    axis_fn, _, _ = _bindings()
    c_origin = _pack3(origin, "origin")
    c_normal = _pack3(raw_normal, "raw_normal")
    out_unit = (ctypes.c_double * 3)(math.nan, math.nan, math.nan)
    out_end = (ctypes.c_double * 3)(math.nan, math.nan, math.nan)
    rc = axis_fn(c_origin, c_normal, ctypes.c_uint8(1 if flip else 0), out_unit, out_end)
    _native_calls += 1
    if rc != 0:
        raise ValueError("surface normal is degenerate or invalid")
    return _unpack3(out_unit, "surface_normal_axis"), _unpack3(out_end, "surface_normal_axis")


def normal_displacement_distance(normal, distance):
    """Return signed displacement ``distance * normalize(normal)`` from Rust."""
    global _native_calls
    _, dist_fn, _ = _bindings()
    c_normal = _pack3(normal, "normal")
    d = float(distance)
    if not math.isfinite(d):
        raise ValueError("distance must be finite")
    out_delta = (ctypes.c_double * 3)(math.nan, math.nan, math.nan)
    rc = dist_fn(c_normal, ctypes.c_double(d), out_delta)
    _native_calls += 1
    if rc != 0:
        raise ValueError("normal displacement distance is invalid")
    return _unpack3(out_delta, "normal_displacement_distance")


def normal_displacement_to_point(origin, target, normal):
    """Return projection of ``target - origin`` onto ``normalize(normal)`` from Rust."""
    global _native_calls
    _, _, point_fn = _bindings()
    c_origin = _pack3(origin, "origin")
    c_target = _pack3(target, "target")
    c_normal = _pack3(normal, "normal")
    out_delta = (ctypes.c_double * 3)(math.nan, math.nan, math.nan)
    rc = point_fn(c_origin, c_target, c_normal, out_delta)
    _native_calls += 1
    if rc != 0:
        raise ValueError("normal displacement target is invalid")
    return _unpack3(out_delta, "normal_displacement_to_point")
