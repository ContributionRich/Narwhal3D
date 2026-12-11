"""ctypes adapter for the Rust surface-construction decisions in ``native/pure_core``.

Loft section alignment and corner-surface checks are decided ONLY here: the Python twins
are retired, and their answers on rhino3dm 8.35.0 Linux x86_64 are frozen as Rust fixtures
(native/pure_core/tests/loft_alignment_frozen.rs). The library is required: a missing one
raises NativeSurfaceError. Input Rust cannot decide (a non-finite sample) is refused by name.
Inputs are sampled xyz points from exact curves; Rust only decides, it never builds geometry.
"""
from __future__ import annotations

import array
import ctypes
import os
import sys
import threading
from pathlib import Path

_ABI = 1
_ENV = "NARWHAL_PURE_CORE"
_lock = threading.Lock()
_loaded = None
_library = None
calls = 0


def _name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so"


def _lib():
    global _loaded, _library
    explicit = os.environ.get(_ENV)
    key = explicit or "<packaged>"
    if _loaded == key:
        return _library
    with _lock:
        if _loaded == key:
            return _library
        _loaded, _library = key, None
        path = Path(explicit).expanduser() if explicit else \
            Path(__file__).resolve().parent / "native" / _name()
        if not path.is_file():
            return None
        try:
            lib = ctypes.CDLL(str(path))
            lib.narwhal_pure_core_abi_version.restype = ctypes.c_uint32
            if lib.narwhal_pure_core_abi_version() != _ABI:
                return None
            d = ctypes.POINTER(ctypes.c_double)
            lib.narwhal_pure_core_loft_should_reverse.argtypes = [d, d, ctypes.c_size_t, ctypes.c_ubyte]
            lib.narwhal_pure_core_loft_should_reverse.restype = ctypes.c_int32
            lib.narwhal_pure_core_nearest_index.argtypes = [d, d, ctypes.c_size_t]
            lib.narwhal_pure_core_nearest_index.restype = ctypes.c_int64
            lib.narwhal_pure_core_corner_problem.argtypes = [
                d, ctypes.c_size_t, ctypes.c_double, ctypes.POINTER(ctypes.c_uint64)]
            lib.narwhal_pure_core_corner_problem.restype = ctypes.c_int32
        except (AttributeError, OSError):
            return None
        _library = lib
        return lib


NOT_FINITE = ("refused: a section or corner evaluates to a point that is not finite, so "
              "its orientation cannot be decided")


class NativeSurfaceError(RuntimeError):
    """The required pure-core surface decisions are missing or answered out of bounds."""


def _required():
    lib = _lib()
    if lib is None:
        raise NativeSurfaceError(
            "required pure-core surface decisions missing (NARWHAL_PURE_CORE / packaged "
            "library absent or of another ABI)")
    return lib


def _flat(points):
    data = array.array("d", (float(c) for p in points for c in p[:3]))
    return data, (ctypes.c_double * len(data)).from_buffer(data)


def should_reverse(previous, current, closed):
    """Whether `current` must be reversed to run with `previous` (equal-length samples)."""
    global calls
    lib = _required()
    if len(previous) != len(current) or len(previous) < 2:
        raise ValueError(f"loft alignment needs two equal sample lists of 2 or more points "
                         f"(got {len(previous)} and {len(current)})")
    keep_a, a = _flat(previous)
    keep_b, b = _flat(current)
    result = lib.narwhal_pure_core_loft_should_reverse(a, b, len(previous), int(bool(closed)))
    if result == -2:
        raise ValueError(NOT_FINITE)
    if result not in (0, 1):
        raise NativeSurfaceError(f"loft alignment export failed with status {result}")
    calls += 1
    return bool(result)


def nearest_index(target, candidates):
    """Index of the candidate nearest `target` (the first on a tie)."""
    global calls
    lib = _required()
    if not candidates:
        raise ValueError("nearest seam knot: no candidates")
    keep_t, t = _flat([target])
    keep_c, c = _flat(candidates)
    result = lib.narwhal_pure_core_nearest_index(t, c, len(candidates))
    if result == -2:
        raise ValueError(NOT_FINITE)
    if not 0 <= result < len(candidates):
        raise NativeSurfaceError(f"nearest seam knot export failed with status {result}")
    calls += 1
    return int(result)


def corner_problem(corners, tolerance):
    """(code, (i, j)): 0 ok, 1 not 3 or 4 corners, 2 coincident pair (1-based), 3 the first
    three collinear."""
    global calls
    lib = _required()
    keep, data = _flat(corners) if corners else (None, (ctypes.c_double * 3)())
    pair = (ctypes.c_uint64 * 2)()
    code = lib.narwhal_pure_core_corner_problem(data, len(corners), float(tolerance), pair)
    if code == -2:
        raise ValueError(NOT_FINITE)
    if code not in (0, 1, 2, 3):
        raise NativeSurfaceError(f"corner check export failed with status {code}")
    calls += 1
    return code, (int(pair[0]), int(pair[1]))
