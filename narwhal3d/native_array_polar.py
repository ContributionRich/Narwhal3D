"""Required Rust-backed polar array step-angle and transform math (#465).

Python owns only command prompts, CPlane axis lookup, applying returned 4x4
matrices to ``rhino3dm`` copies, and Undo. No Python math fallback exists.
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

ERR_INVALID_ARG = -1
ERR_INVALID_COUNT = -2
ERR_ZERO_FILL = -3
ERR_CAPACITY = -4

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeArrayPolarError(RuntimeError):
    """Required native polar-array support is missing, stale, or invalid."""


class ArrayPolarInputError(ValueError):
    """Input validation refusal returned by the native polar-array core."""

    def __init__(self, code: int, message: str):
        super().__init__(message)
        self.code = code


def _library_name() -> str:
    return "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeArrayPolarError(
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
                raise NativeArrayPolarError(f"array-polar native ABI mismatch: {path}")
            step_fn = lib.narwhal_pure_core_array_polar_step_angle_deg_v1
            step_fn.argtypes = [ctypes.c_size_t, ctypes.c_double, _F64P]
            step_fn.restype = ctypes.c_int32
            steps_fn = lib.narwhal_pure_core_array_polar_compute_steps_v1
            steps_fn.argtypes = [
                _F64P, _F64P, ctypes.c_size_t, ctypes.c_double, ctypes.c_uint8,
                _F64P, _F64P, _F64P, ctypes.c_size_t, _SIZEP,
            ]
            steps_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeArrayPolarError(
                f"required array-polar native library missing or stale: {path}: {exc}"
            ) from exc
        fns = (step_fn, steps_fn)
        _cache = (signature, fns, lib)
        return fns


def _pack3(vec, name: str):
    try:
        vals = tuple(float(c) for c in vec)
    except (TypeError, ValueError) as exc:
        raise ArrayPolarInputError(ERR_INVALID_ARG, f"{name} must be a 3D vector") from exc
    if len(vals) != 3 or not all(math.isfinite(c) for c in vals):
        raise ArrayPolarInputError(ERR_INVALID_ARG, f"{name} must be a finite 3D vector")
    return (ctypes.c_double * 3)(*vals)


def _raise_rc(rc: int) -> None:
    if rc == ERR_ZERO_FILL:
        raise ArrayPolarInputError(rc, "fill angle cannot be 0")
    if rc == ERR_INVALID_COUNT:
        raise ArrayPolarInputError(rc, "item count must be at least 2")
    if rc == ERR_CAPACITY:
        raise NativeArrayPolarError("native array-polar output buffer capacity mismatch")
    raise ArrayPolarInputError(rc, "invalid polar array parameters")


def _reset_for_tests() -> None:
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0


def step_angle_deg(count: int, fill_deg: float) -> float:
    """Return signed per-item step angle in degrees from Rust."""
    global _native_calls
    if not isinstance(count, int) or isinstance(count, bool) or count < 0:
        raise ArrayPolarInputError(ERR_INVALID_COUNT, "item count must be an integer >= 2")
    step_fn, _ = _bindings()
    out_step = ctypes.c_double(math.nan)
    rc = step_fn(ctypes.c_size_t(count), ctypes.c_double(float(fill_deg)), ctypes.byref(out_step))
    _native_calls += 1
    if rc != 0:
        _raise_rc(rc)
    val = float(out_step.value)
    if not math.isfinite(val):
        raise NativeArrayPolarError("native step_angle_deg returned non-finite angle")
    return val


def compute_polar_steps(center, axis, count: int, fill_deg: float, rotate: bool = True, pivot=None):
    """Return ``[(angle_deg, flat_4x4_matrix), ...]`` for all ``count`` items from Rust."""
    global _native_calls
    if not isinstance(count, int) or isinstance(count, bool) or count < 0:
        raise ArrayPolarInputError(ERR_INVALID_COUNT, "item count must be an integer >= 2")
    _, steps_fn = _bindings()
    c_center = _pack3(center, "center")
    c_axis = _pack3(axis, "axis")
    c_rotate = ctypes.c_uint8(1 if rotate else 0)
    c_pivot = None if rotate else _pack3(pivot, "pivot")
    c_count = ctypes.c_size_t(count)
    c_fill = ctypes.c_double(float(fill_deg))
    out_len = ctypes.c_size_t(0)
    rc = steps_fn(
        c_center, c_axis, c_count, c_fill, c_rotate, c_pivot,
        None, None, ctypes.c_size_t(0), ctypes.byref(out_len),
    )
    _native_calls += 1
    if rc != 0:
        _raise_rc(rc)
    n = int(out_len.value)
    if n != count:
        raise NativeArrayPolarError(f"native array-polar sizing mismatch: {n} != {count}")
    angles_buf = (ctypes.c_double * n)()
    mats_buf = (ctypes.c_double * (n * 16))()
    filled = ctypes.c_size_t(0)
    rc = steps_fn(
        c_center, c_axis, c_count, c_fill, c_rotate, c_pivot,
        angles_buf, mats_buf, ctypes.c_size_t(n), ctypes.byref(filled),
    )
    _native_calls += 1
    if rc != 0:
        _raise_rc(rc)
    if int(filled.value) != n:
        raise NativeArrayPolarError(f"native array-polar fill mismatch: {int(filled.value)} != {n}")
    steps = []
    for i in range(n):
        angle = float(angles_buf[i])
        mat = tuple(float(mats_buf[i * 16 + j]) for j in range(16))
        if not math.isfinite(angle) or not all(math.isfinite(v) for v in mat):
            raise NativeArrayPolarError("native compute_polar_steps returned non-finite output")
        steps.append((angle, mat))
    return steps
