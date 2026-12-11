"""Rust inversion of arc length (`arclength.PreparedLength`), the only route.

Rust repeats the retired `arclength._invert` on the prepared span table, evaluating
the curve from its `Encode()` record with its class's own openNURBS evaluator
(NurbsCurve, ArcCurve, LineCurve, PolylineCurve, PolyCurve), so each parameter is
bit-identical to the retired route (frozen on Linux/glibc). A curve Rust does not read
is refused by name (`ArcLengthRefused`); a missing library raises
`NativeArcLengthError`. The parameters are positions along an existing curve; this never
changes document geometry.
"""
from __future__ import annotations

import array
import base64
import ctypes
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
#: `out_status` values
DONE = 0
OUTSIDE = 2
_lock = threading.Lock()
_signature = None
_binding = None
_native_calls = 0
_D = ctypes.POINTER(ctypes.c_double)


class NativeArcLengthError(RuntimeError):
    """The pure-core library or its arc-length export is missing."""


class ArcLengthRefused(ValueError):
    """Rust does not measure this curve; the reason names it."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _arclength_binding():
    global _signature, _binding
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if _signature == signature and _binding is not None:
        return _binding
    with _lock:
        if _signature == signature and _binding is not None:
            return _binding
        packaged = Path(__file__).resolve().parent / "native" / _library_name()
        path = Path(explicit).expanduser() if explicit else packaged
        try:
            fn = ctypes.CDLL(str(path)).narwhal_pure_core_parameters_at_lengths_record
        except (AttributeError, OSError) as exc:
            raise NativeArcLengthError(f"pure-core arc-length export unavailable at {path}: {exc}") from exc
        fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_double, ctypes.c_double,
                       _D, ctypes.c_size_t, _D, ctypes.c_double, ctypes.c_ubyte,
                       _D, _D, ctypes.c_size_t, ctypes.c_double,
                       _D, ctypes.c_size_t, _D, ctypes.POINTER(ctypes.c_ubyte)]
        fn.restype = ctypes.c_int32
        _signature, _binding = signature, fn
        return fn


def available():
    try:
        _arclength_binding()
    except NativeArcLengthError:
        return False
    return True


def _doubles(values):
    buf = array.array("d", values)
    return buf, (ctypes.c_double * len(buf)).from_buffer(buf)


class PackedTable:
    """One prepared curve's record and span table as ctypes arrays, packed once."""

    __slots__ = ("args", "kind", "_keep")

    def __init__(self, curve, table, nodes, weights):
        record = base64.b64decode(curve.Encode()["data"])
        table_knots, c_table = _doubles(table.knots)
        cum, c_cum = _doubles(table.cum)
        nodes, c_nodes = _doubles(nodes)
        weights, c_weights = _doubles(weights)
        self._keep = (record, table_knots, cum, nodes, weights)
        self.kind = type(curve).__name__
        self.args = (record, len(record), float(table.t0), float(table.t1),
                     c_table, len(table_knots), c_cum, float(table.total), int(table.exact),
                     c_nodes, c_weights, len(nodes))


def pack(curve, table, nodes, weights):
    """The packing of a prepared curve for :func:`parameters_at`."""
    _arclength_binding()
    return PackedTable(curve, table, nodes, weights)


def parameters_at(packed, lengths, tolerance):
    """``[(t, inside)]`` for each of `lengths`; ``inside`` is False (and `t` NaN) for a
    length outside the curve, which the caller refuses by name."""
    global _native_calls
    fn = _arclength_binding()
    values, c_values = _doubles(float(s) for s in lengths)
    n = len(values)
    out, c_out = _doubles(bytes(8 * n))
    status = (ctypes.c_ubyte * n)()
    code = fn(*packed.args, float(tolerance), c_values, n, c_out, status)
    if code == 1:
        raise ArcLengthRefused(
            f"arc length: this {packed.kind} is not a 3-D curve Rust reads (status {code})")
    if code != 0:
        raise ArcLengthRefused(
            f"arc length: Rust cannot measure this {packed.kind} at tolerance "
            f"{tolerance!r} (status {code})")
    _native_calls += 1
    return [(out[i], status[i] == DONE) for i in range(n)]
