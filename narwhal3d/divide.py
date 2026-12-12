"""Required Rust-backed ``Divide`` polyline placement adapter.

Python owns only input tuple marshaling and ctypes calls; Rust
(``native/pure_core/src/divide.rs``) owns all arc-length, equal-length, and
equal-chord placement arithmetic and geometric refusals. No Python fallback
exists when the native library is missing, stale, or fails ABI checks.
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
_DIVIDE_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"

_MODE_COUNT = 0
_MODE_LENGTH = 1
_MODE_CHORD = 2

_OK = 0
_ERR_SHORT = 1
_ERR_EMPTY_POINTS = -2
_ERR_SINGLE_POINT = -3
_ERR_INVALID_COUNT = -4
_ERR_NON_POSITIVE_STEP = -5
_ERR_ZERO_LENGTH = -6
_ERR_STEP_TOO_LONG = -7
_ERR_CHORD_UNPLACEABLE = -8
_ERR_NON_FINITE_POINT = -9
_ERR_OUTPUT_LIMIT = -10

_MAX_OUTPUT_POINTS = 1_000_000
_SENTINEL_LEN = 0xDEAD_BEEF

_DP = ctypes.POINTER(ctypes.c_double)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeDivideError(RuntimeError):
    """Required native Divide library is missing, stale, or failed ABI checks."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeDivideError(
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
            core_ver = lib.narwhal_pure_core_abi_version
            core_ver.argtypes, core_ver.restype = [], ctypes.c_uint32
            if core_ver() != _ABI_VERSION:
                raise NativeDivideError(f"Divide native core ABI mismatch: {path}")
            div_ver = lib.narwhal_pure_core_divide_abi_version
            div_ver.argtypes, div_ver.restype = [], ctypes.c_uint32
            if div_ver() != _DIVIDE_ABI_VERSION:
                raise NativeDivideError(f"Divide native ABI version mismatch: {path}")
            fn = lib.narwhal_pure_core_divide_polyline_v1
            fn.argtypes = [
                _DP, ctypes.c_size_t, ctypes.c_size_t,
                ctypes.c_uint32, ctypes.c_size_t, ctypes.c_double,
                _DP, ctypes.c_size_t, _SIZEP,
            ]
            fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeDivideError(
                f"required Divide native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, fn, lib)
        return fn


def available():
    """True when the required Rust Divide ABI is loadable and matches version."""
    try:
        _bindings()
        return True
    except NativeDivideError:
        return False


def _pack_points(points):
    if not points:
        raise ValueError("need at least one point")
    pts = list(points)
    if len(pts) < 2:
        raise ValueError("need at least two points (a degenerate curve)")
    dim = None
    flat = array.array("d")
    for p in pts:
        try:
            coords = tuple(p)
        except TypeError:
            raise ValueError(f"invalid point {p!r} (need at least 2 coords)") from None
        if len(coords) < 2:
            raise ValueError(f"invalid point {p!r} (need at least 2 coords)")
        if dim is None:
            dim = len(coords)
        elif len(coords) != dim:
            raise ValueError("all points must have the same number of coordinates")
        for c in coords:
            if isinstance(c, bool):
                raise ValueError("point coordinates must be finite numbers")
            try:
                v = float(c)
            except (TypeError, ValueError):
                raise ValueError("point coordinates must be finite numbers") from None
            flat.append(v)
    return flat, len(pts), dim


def _raise_for_code(code, *, count=0, step=0.0, step_label="length"):
    if code == _ERR_EMPTY_POINTS:
        raise ValueError("need at least one point")
    if code == _ERR_SINGLE_POINT:
        raise ValueError("need at least two points (a degenerate curve)")
    if code == _ERR_INVALID_COUNT:
        raise ValueError("n must be >= 1 (got %r)" % (count,))
    if code == _ERR_NON_POSITIVE_STEP:
        raise ValueError("%s must be positive (got %r)" % (step_label, step))
    if code == _ERR_ZERO_LENGTH:
        raise ValueError("the curve has zero length")
    if code == _ERR_STEP_TOO_LONG:
        raise ValueError("%s (%g) is longer than the curve" % (step_label, step))
    if code == _ERR_CHORD_UNPLACEABLE:
        raise ValueError("chord (%g) cannot be placed on the curve" % (step,))
    if code == _ERR_NON_FINITE_POINT:
        raise ValueError("point coordinates must be finite numbers")
    if code == _ERR_OUTPUT_LIMIT:
        raise ValueError("divide output exceeds maximum point limit")
    raise NativeDivideError(f"Divide native protocol failure ({code})")


def _call_native(points, mode, *, count=0, step=0.0, step_label="length"):
    global _native_calls
    fn = _bindings()
    flat, n_points, dim = _pack_points(points)
    if mode == _MODE_COUNT and count + 1 > _MAX_OUTPUT_POINTS:
        raise ValueError("divide output exceeds maximum point limit")
    in_view = (ctypes.c_double * len(flat)).from_buffer(flat)
    needed = ctypes.c_size_t(_SENTINEL_LEN)
    try:
        rc = fn(in_view, n_points, dim, mode, count, step, None, 0, ctypes.byref(needed))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeDivideError(f"Divide native ABI call failed: {exc}") from exc
    if rc < 0:
        if needed.value != _SENTINEL_LEN:
            raise NativeDivideError("Divide native error wrote output count")
        _raise_for_code(rc, count=count, step=step, step_label=step_label)
    if rc != _ERR_SHORT:
        raise NativeDivideError(f"Divide native sizing returned unexpected status ({rc})")
    cap = needed.value
    if cap == 0 or cap % dim != 0 or cap // dim > _MAX_OUTPUT_POINTS:
        raise NativeDivideError(f"Divide native returned invalid output size ({cap})")
    out_buf = array.array("d", [0.0]) * cap
    out_view = (ctypes.c_double * cap).from_buffer(out_buf)
    written = ctypes.c_size_t(_SENTINEL_LEN)
    try:
        rc2 = fn(in_view, n_points, dim, mode, count, step, out_view, cap, ctypes.byref(written))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeDivideError(f"Divide native ABI call failed: {exc}") from exc
    if rc2 != _OK or written.value != cap:
        raise NativeDivideError(f"Divide native fill failed (rc={rc2}, written={written.value}, cap={cap})")
    _native_calls += 1
    return [tuple(out_buf[i:i + dim]) for i in range(0, cap, dim)]


def by_count(points, n):
    """n+1 positions along the curve, evenly spaced by arc length."""
    if isinstance(n, bool) or not isinstance(n, int):
        raise ValueError("n must be an integer (got %r)" % (n,))
    if n < 1:
        raise ValueError("n must be >= 1 (got %r)" % (n,))
    return _call_native(points, _MODE_COUNT, count=n)


def _as_positive_step(value, label):
    if isinstance(value, bool):
        raise ValueError("%s must be a number (got %r)" % (label, value))
    try:
        step = float(value)
    except (TypeError, ValueError):
        raise ValueError("%s must be a number (got %r)" % (label, value)) from None
    if not math.isfinite(step) or step <= 0.0:
        raise ValueError("%s must be positive (got %r)" % (label, value))
    return step


def by_length(points, length):
    """A point every ``length`` units of arc length; short tail left unmarked."""
    step = _as_positive_step(length, "length")
    return _call_native(points, _MODE_LENGTH, step=step, step_label="length")


def by_chord(points, chord):
    """A point every ``chord`` units of straight-line distance apart."""
    step = _as_positive_step(chord, "chord")
    return _call_native(points, _MODE_CHORD, step=step, step_label="chord")


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
