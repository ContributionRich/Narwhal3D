"""Rust display tessellation of one curve (`bridge._display_samples`).

The only route. A `NurbsCurve` is passed as its knots and control points
(`narwhal_pure_core_curve_display_samples`); every other class (ArcCurve, LineCurve,
PolylineCurve, PolyCurve) as its `Encode()` record
(`narwhal_pure_core_curve_display_samples_record`), evaluated with the class's own
openNURBS evaluator. Display only: the samples are viewport vertices, never document
geometry. A curve Rust cannot read is refused by name (`DisplaySamplesRefused`); a
missing library or export raises `NativeDisplayError`.
"""
from __future__ import annotations

import array
import base64
import ctypes
import os
from pathlib import Path
import sys
import threading

import rhino3dm as r3

_ENV = "NARWHAL_PURE_CORE"
_ERR_SIZE = -3
_NOT_RECOGNISED = 1
#: points the first call has room for; a larger curve reports its count and is
#: called once more with exactly that room
_FIRST_CAPACITY = 256
_lock = threading.Lock()
_signature = None
_bindings = None
_native_calls = 0


class NativeDisplayError(RuntimeError):
    """The pure-core library or its display exports are missing."""


class DisplaySamplesRefused(ValueError):
    """Rust does not tessellate this curve; the reason names it."""


def _nurbs_data():
    try:
        from . import nurbs_data
    except ImportError:          # loaded standalone (tests / probes)
        import nurbs_data
    return nurbs_data


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _display_bindings():
    """(NURBS export, record export); raises NativeDisplayError when either is missing."""
    global _signature, _bindings
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if _signature == signature and _bindings is not None:
        return _bindings
    with _lock:
        if _signature == signature and _bindings is not None:
            return _bindings
        packaged = Path(__file__).resolve().parent / "native" / _library_name()
        path = Path(explicit).expanduser() if explicit else packaged
        try:
            lib = ctypes.CDLL(str(path))
            nurbs = lib.narwhal_pure_core_curve_display_samples
            record = lib.narwhal_pure_core_curve_display_samples_record
        except (AttributeError, OSError) as exc:
            raise NativeDisplayError(f"pure-core display exports unavailable at {path}: {exc}") from exc
        nurbs.argtypes = [ctypes.c_size_t, ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                          ctypes.POINTER(ctypes.c_double), ctypes.c_size_t, ctypes.c_ubyte,
                          ctypes.c_double, ctypes.c_double, ctypes.c_double,
                          ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_double),
                          ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        nurbs.restype = ctypes.c_int32
        record.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_double,
                           ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_double),
                           ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        record.restype = ctypes.c_int32
        _signature, _bindings = signature, (nurbs, record)
        return _bindings


def available():
    try:
        _display_bindings()
    except NativeDisplayError:
        return False
    return True


def _call(fn, args):
    """Run `fn(*args, params, points, capacity, count)`, refetching once at the size
    a too-small buffer reports."""
    count = ctypes.c_size_t()
    capacity = _FIRST_CAPACITY
    for _attempt in range(2):
        params = array.array("d", bytes(8 * capacity))
        points = array.array("d", bytes(24 * capacity))
        code = fn(*args, (ctypes.c_double * capacity).from_buffer(params),
                  (ctypes.c_double * (3 * capacity)).from_buffer(points),
                  capacity, ctypes.byref(count))
        if code != _ERR_SIZE:
            return code, count.value, params, points
        capacity = count.value
    return code, count.value, params, points


def display_samples(curve, tolerance):
    """``(params, points)`` of `bridge._display_samples(curve, tolerance)`.

    Raises DisplaySamplesRefused for a curve Rust does not read (another class, a 2-D
    record, a curve openNURBS cannot evaluate, a NaN tolerance), naming the curve and
    the reason.
    """
    global _native_calls
    nurbs_fn, record_fn = _display_bindings()
    kind = type(curve).__name__
    if isinstance(curve, r3.NurbsCurve):
        order, rational, knots, cvs = _nurbs_data().arrays(curve)   # homogeneous CVs
        domain = curve.Domain
        code, n, params, points = _call(nurbs_fn, (
            order, (ctypes.c_double * len(knots)).from_buffer(knots), len(knots),
            (ctypes.c_double * len(cvs)).from_buffer(cvs), len(cvs) // 4,
            int(rational), float(domain.T0), float(domain.T1), float(tolerance)))
    elif isinstance(curve, r3.Curve):
        record = base64.b64decode(curve.Encode()["data"])
        code, n, params, points = _call(record_fn, (record, len(record), float(tolerance)))
    else:
        raise DisplaySamplesRefused(f"display: a {kind} is not a curve")
    if code == _NOT_RECOGNISED:
        raise DisplaySamplesRefused(
            f"display: this {kind} is not a 3-D curve Rust reads (status {code}); not drawn")
    if code != 0:
        raise DisplaySamplesRefused(
            f"display: Rust cannot tessellate this {kind} at tolerance {tolerance!r} "
            f"(status {code}); not drawn")
    _native_calls += 1
    return (params[:n].tolist(),
            list(zip(points[0:3 * n:3], points[1:3 * n:3], points[2:3 * n:3])))
