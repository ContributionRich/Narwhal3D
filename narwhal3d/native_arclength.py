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
_length_binding = None
_native_calls = 0
_LENGTH_REASONS = {
    -10: "invalid order or control point count",
    -11: "invalid knot vector length",
    -12: "non-finite knot",
    -13: "non-monotone knots",
    -14: "excessive knot multiplicity",
    -15: "non-finite control point",
    -16: "non-positive weight",
    -17: "degenerate domain",
    -18: "non-finite derivative",
    -19: "non-finite arc length",
}


def _nurbs_data():
    try:
        from . import nurbs_data
    except ImportError:          # loaded standalone (tests / probes)
        import nurbs_data
    return nurbs_data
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
    global _signature, _binding, _length_binding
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
            lib = ctypes.CDLL(str(path))
            fn = lib.narwhal_pure_core_parameters_at_lengths_record
            lfn = lib.narwhal_pure_core_nurbs_length_sum
        except (AttributeError, OSError) as exc:
            raise NativeArcLengthError(f"pure-core arc-length export unavailable at {path}: {exc}") from exc
        fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_double, ctypes.c_double,
                       _D, ctypes.c_size_t, _D, ctypes.c_double, ctypes.c_ubyte,
                       _D, _D, ctypes.c_size_t, ctypes.c_double,
                       _D, ctypes.c_size_t, _D, ctypes.POINTER(ctypes.c_ubyte)]
        fn.restype = ctypes.c_int32
        _Z = ctypes.POINTER(ctypes.c_size_t)
        lfn.argtypes = [ctypes.c_size_t, _Z, _Z, _D, ctypes.c_size_t,
                        _Z, _D, ctypes.c_size_t, ctypes.POINTER(ctypes.c_ubyte), _D]
        lfn.restype = ctypes.c_int32
        _signature, _binding, _length_binding = signature, fn, lfn
        return fn


def nurbs_length(curves):
    """Exact arc length (or PolyCurve sum) of NURBS curve(s) via required Rust export."""
    _arclength_binding()
    items = (curves,) if hasattr(curves, "Knots") else tuple(curves)
    if not items:
        raise ArcLengthRefused("empty polycurve")
    nd = _nurbs_data()
    n = len(items)
    orders, k_counts, cv_counts = (ctypes.c_size_t * n)(), (ctypes.c_size_t * n)(), (ctypes.c_size_t * n)()
    rats = (ctypes.c_ubyte * n)()
    knots, cvs = array.array("d"), array.array("d")
    for i, curve in enumerate(items):
        try:
            order, rational, k, c = nd.arrays(curve)
        except Exception as exc:  # noqa: BLE001
            raise ArcLengthRefused(str(exc) or type(exc).__name__) from exc
        if len(c) % 4 != 0:
            raise ArcLengthRefused(_LENGTH_REASONS[-10])
        orders[i], k_counts[i], cv_counts[i], rats[i] = int(order), len(k), len(c) // 4, int(bool(rational))
        knots.extend(k)
        cvs.extend(c)
    c_knots = (ctypes.c_double * len(knots)).from_buffer(knots) if knots else None
    c_cvs = (ctypes.c_double * len(cvs)).from_buffer(cvs) if cvs else None
    out = ctypes.c_double(0.0)
    code = _length_binding(n, orders, k_counts, c_knots, len(knots),
                           cv_counts, c_cvs, len(cvs) // 4, rats, ctypes.byref(out))
    if code == 0:
        return float(out.value)
    if code in _LENGTH_REASONS:
        raise ArcLengthRefused(_LENGTH_REASONS[code])
    raise NativeArcLengthError(f"pure-core curve length protocol error ({code})")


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
