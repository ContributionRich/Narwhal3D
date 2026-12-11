"""Required Rust-backed spacing validation, defaults, and offsets for `Array`.

Marshals to ``narwhal_pure_core`` via ctypes. No Python math fallback exists.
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
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_ERR_ZERO_SPACING = -2
_ERR_NO_DEFAULT = -3

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeArrayLinearError(RuntimeError):
    """Required native linear-array support is missing, stale, or invalid."""


def _library_name():
    return "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeArrayLinearError(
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
                raise NativeArrayLinearError(f"array-linear native ABI mismatch: {path}")

            val_fn = lib.narwhal_pure_core_array_validate_spacing_v1
            val_fn.argtypes = [ctypes.c_double, _F64P]
            val_fn.restype = ctypes.c_int32

            def_fn = lib.narwhal_pure_core_array_default_spacing_v1
            def_fn.argtypes = [
                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32,
                ctypes.c_uint8, ctypes.c_uint8, ctypes.c_double,
                ctypes.c_uint8, ctypes.c_double, _F64P,
            ]
            def_fn.restype = ctypes.c_int32

            off_fn = lib.narwhal_pure_core_array_linear_offsets_v1
            off_fn.argtypes = [
                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32,
                ctypes.c_double, ctypes.c_double, ctypes.c_double,
                _F64P, _F64P, _F64P, _F64P, ctypes.c_size_t, _SIZEP,
            ]
            off_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeArrayLinearError(
                f"required array-linear native library missing or stale: {path}: {exc}"
            ) from exc
        fns = (val_fn, def_fn, off_fn)
        _cache = (signature, fns, lib)
        return fns


def _pack3(vec, name):
    vals = tuple(float(c) for c in vec)
    if len(vals) != 3 or not all(math.isfinite(c) for c in vals):
        raise ValueError(f"{name} must be a finite 3D vector")
    return (ctypes.c_double * 3)(*vals)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0


def validate_spacing(spacing):
    """Validate a typed unit-cell spacing via Rust; refuse zero or non-finite values."""
    global _native_calls
    val_fn, _, _ = _bindings()
    out = ctypes.c_double(math.nan)
    rc = val_fn(ctypes.c_double(float(spacing)), ctypes.byref(out))
    _native_calls += 1
    if rc == _ERR_ZERO_SPACING:
        raise ValueError("Array: spacing must be non-zero")
    if rc != 0:
        raise ValueError("Array: spacing must be a finite non-zero number")
    return float(out.value)


def default_spacing(nx, ny, nz, axis, sx=None, sy=None):
    """Resolve Enter-default spacing for axis (0=X, 1=Y, 2=Z) via Rust, or None."""
    global _native_calls
    _, def_fn, _ = _bindings()
    out = ctypes.c_double(math.nan)
    rc = def_fn(
        ctypes.c_uint32(int(nx)), ctypes.c_uint32(int(ny)), ctypes.c_uint32(int(nz)),
        ctypes.c_uint8(int(axis)),
        ctypes.c_uint8(0 if sx is None else 1), ctypes.c_double(0.0 if sx is None else float(sx)),
        ctypes.c_uint8(0 if sy is None else 1), ctypes.c_double(0.0 if sy is None else float(sy)),
        ctypes.byref(out),
    )
    _native_calls += 1
    if rc == _ERR_NO_DEFAULT:
        return None
    if rc == _ERR_ZERO_SPACING:
        raise ValueError("Array: spacing must be non-zero")
    if rc != 0:
        raise ValueError("Array: invalid counts or spacing")
    return float(out.value)


def linear_offsets(nx, ny, nz, sx, sy, sz, xaxis, yaxis, zaxis):
    """Compute all copy translation vectors (excluding original) via Rust."""
    global _native_calls
    _, _, off_fn = _bindings()
    cx, cy, cz = _pack3(xaxis, "xaxis"), _pack3(yaxis, "yaxis"), _pack3(zaxis, "zaxis")
    count = ctypes.c_size_t(0)
    rc = off_fn(
        ctypes.c_uint32(int(nx)), ctypes.c_uint32(int(ny)), ctypes.c_uint32(int(nz)),
        ctypes.c_double(float(sx)), ctypes.c_double(float(sy)), ctypes.c_double(float(sz)),
        cx, cy, cz, None, ctypes.c_size_t(0), ctypes.byref(count),
    )
    _native_calls += 1
    if rc == _ERR_ZERO_SPACING:
        raise ValueError("Array: spacing must be non-zero")
    if rc != 0:
        raise ValueError("Array: invalid counts, spacings, or CPlane axes")
    n = int(count.value)
    if n == 0:
        return []
    buf = (ctypes.c_double * (n * 3))()
    rc2 = off_fn(
        ctypes.c_uint32(int(nx)), ctypes.c_uint32(int(ny)), ctypes.c_uint32(int(nz)),
        ctypes.c_double(float(sx)), ctypes.c_double(float(sy)), ctypes.c_double(float(sz)),
        cx, cy, cz, buf, ctypes.c_size_t(n), ctypes.byref(count),
    )
    _native_calls += 1
    if rc2 != 0:
        raise NativeArrayLinearError(f"native linear_offsets fill failed with rc={rc2}")
    return [(float(buf[i * 3]), float(buf[i * 3 + 1]), float(buf[i * 3 + 2])) for i in range(n)]
