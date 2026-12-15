"""REQUIRED Rust equal-chord-length curve split parameter solver (`Divide` with `Split=Yes`).

Computes exact interior split parameters on a NURBS curve via
`native/pure_core/src/divide_chord.rs`.

Error contract: this binding is REQUIRED (no Python fallback). A missing, stale,
or invalid library raises `NativeDivideChordError(RuntimeError)` explicitly.
Geometric refusals (non-positive chord, zero-length curve, chord longer than the
curve) raise `ValueError`.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
_ABI_VERSION = 1
_INITIAL_CAP = 64

DIVIDE_CHORD_OK = 0
DIVIDE_CHORD_ERR_NULL = -1
DIVIDE_CHORD_ERR_INPUT = -2
DIVIDE_CHORD_ERR_CAPACITY = -3
DIVIDE_CHORD_ERR_CHORD_TOO_LONG = -4
DIVIDE_CHORD_ERR_ZERO_LENGTH = -5
DIVIDE_CHORD_ERR_OVERLAP = -6

_D = ctypes.POINTER(ctypes.c_double)
_lock = threading.Lock()
_cached = None


class NativeDivideChordError(RuntimeError):
    """The native equal-chord divide binding is missing, stale, or failed."""


def _reset_for_tests():
    """Clear the cached library binding (used by tests)."""
    global _cached
    with _lock:
        _cached = None


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _binding():
    global _cached
    explicit = os.environ.get(_ENV)
    signature = ("packaged", None) if explicit is None else ("env", explicit)
    rec = _cached
    if rec is not None and rec[0] == signature:
        return rec[1]
    with _lock:
        rec = _cached
        if rec is not None and rec[0] == signature:
            return rec[1]
        if explicit is None:
            candidates = (Path(__file__).resolve().parent / "native" / _library_name(),)
        else:
            candidates = (Path(explicit).expanduser(),)
        for path in candidates:
            if not path.is_file():
                continue
            try:
                lib = ctypes.CDLL(str(path))
                ver_fn = lib.narwhal_pure_core_abi_version
                ver_fn.argtypes = []
                ver_fn.restype = ctypes.c_uint32
                if int(ver_fn()) != _ABI_VERSION:
                    continue
                fn = lib.narwhal_pure_core_divide_equal_chord_params
            except (AttributeError, OSError):
                continue
            fn.argtypes = [
                ctypes.c_size_t, _D, ctypes.c_size_t, _D, ctypes.c_size_t,
                ctypes.c_ubyte, ctypes.c_double,
                _D, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t),
                ctypes.POINTER(ctypes.c_ubyte),
            ]
            fn.restype = ctypes.c_int32
            _cached = (signature, fn, lib)
            return fn
        raise NativeDivideChordError(
            f"no usable pure-core equal-chord divide library under {signature!r} "
            f"(tried: {', '.join(str(c) for c in candidates)})"
        )


def _doubles(values):
    buf = values if isinstance(values, array.array) and values.typecode == "d" else array.array("d", values)
    return buf, (ctypes.c_double * len(buf)).from_buffer(buf)


def equal_chord_params(order, knots, cvs, rational, chord):
    """Exact interior split parameters ``(params, has_remainder)`` for raw NURBS data."""
    try:
        chord_f = float(chord)
    except (TypeError, ValueError):
        raise ValueError(f"chord must be a number (got {chord!r})") from None
    if not math.isfinite(chord_f) or chord_f <= 0.0:
        raise ValueError(f"chord must be positive (got {chord!r})")

    fn = _binding()
    k_buf, c_knots = _doubles(knots)
    cv_buf, c_cvs = _doubles(cvs)
    if len(cv_buf) % 4 != 0:
        raise ValueError("homogeneous CV array length must be a multiple of 4")

    cap = _INITIAL_CAP
    out_buf = array.array("d", [0.0]) * cap
    c_out = (ctypes.c_double * cap).from_buffer(out_buf)
    out_count = ctypes.c_size_t(0)
    out_rem = ctypes.c_ubyte(0)

    code = fn(
        int(order), c_knots, len(k_buf), c_cvs, len(cv_buf) // 4,
        1 if rational else 0, chord_f,
        c_out, cap, ctypes.byref(out_count), ctypes.byref(out_rem),
    )
    if code == DIVIDE_CHORD_ERR_CAPACITY:
        cap = int(out_count.value)
        out_buf = array.array("d", [0.0]) * cap
        c_out = (ctypes.c_double * cap).from_buffer(out_buf)
        code = fn(
            int(order), c_knots, len(k_buf), c_cvs, len(cv_buf) // 4,
            1 if rational else 0, chord_f,
            c_out, cap, ctypes.byref(out_count), ctypes.byref(out_rem),
        )

    if code == DIVIDE_CHORD_OK:
        return list(out_buf[:int(out_count.value)]), bool(out_rem.value)
    if code == DIVIDE_CHORD_ERR_ZERO_LENGTH:
        raise ValueError("the curve has zero length")
    if code == DIVIDE_CHORD_ERR_CHORD_TOO_LONG:
        raise ValueError(f"chord ({chord_f:g}) is longer than the curve")
    if code == DIVIDE_CHORD_ERR_INPUT:
        raise ValueError(f"invalid equal-chord divide input (chord={chord!r})")
    raise NativeDivideChordError(f"native equal-chord divide failed (code={code})")


def equal_chord_params_for_curve(curve, chord):
    """Exact interior split parameters ``(params, has_remainder)`` for any `rhino3dm.Curve`."""
    import rhino3dm as r3
    from . import nurbs_data

    nurbs = curve if isinstance(curve, r3.NurbsCurve) else curve.ToNurbsCurve()
    if nurbs is None:
        raise ValueError("curve could not be represented as NURBS for equal-chord split")
    order, rational, knots, cvs = nurbs_data.arrays(nurbs)
    return equal_chord_params(order, knots, cvs, rational, chord)
