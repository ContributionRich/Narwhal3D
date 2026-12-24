"""Arc length and point at arc length of a curve, both measured in Rust (the only route).

Rust reads the curve's `Encode()` record (NurbsCurve, ArcCurve, LineCurve, PolylineCurve,
PolyCurve), integrates its speed between its breaks and finds the parameter at a length
on that same table. A whole curve that openNURBS itself reads as a line or an arc keeps
openNURBS's closed form, as the retired Python route did. A curve Rust does not read is refused by name (`ArcLengthRefused`); a
missing library raises `NativeArcLengthError`. This never changes document geometry.
"""
from __future__ import annotations

import array
import base64
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
#: `out_status` values
DONE = 0
#: Rust's length table (`TABLE_HEADER` in arclength.rs): start, end, length, whether it is a
#: closed form, the nodes and the weights of the rule; then the breaks and the running sums.
GL_ORDER = 24
TABLE_HEADER = 4 + 2 * GL_ORDER
#: Ends this close to the curve's own are its ends (`PARAM_EPS` in arclength.rs).
_PARAM_EPS = 1e-12
_lock = threading.Lock()
_signature = None
_binding = None
_length_binding = None
_table_binding = None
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
_TABLE_REASONS = {
    1: "not a 3-D curve Rust reads",
    -4: "its length is not a finite number",
    -5: "the range is outside the curve",
}


def _nurbs_data():
    try:
        from . import nurbs_data
    except ImportError:          # loaded standalone (tests / probes)
        import nurbs_data
    return nurbs_data


def _units():
    try:
        from . import units
    except ImportError:          # loaded standalone (tests / probes)
        import units
    return units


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
    global _signature, _binding, _length_binding, _table_binding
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
            tfn = lib.narwhal_pure_core_curve_length_table_record_v1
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
        tfn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_ubyte, ctypes.c_double,
                        ctypes.c_double, _D, ctypes.c_size_t, _Z]
        tfn.restype = ctypes.c_int32
        _length_binding, _table_binding = lfn, tfn
        _signature, _binding = signature, fn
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


def _record(curve):
    """The curve's own record, as Rust reads it."""
    try:
        return base64.b64decode(curve.Encode()["data"])
    except Exception as exc:  # noqa: BLE001 -- the SDK could not write this curve
        raise ArcLengthRefused(f"arc length: this {type(curve).__name__} has no record: {exc}") from exc


def _table(curve, span=None):
    """Rust's length table of `curve`, whole or over `span`, as one array of doubles."""
    _arclength_binding()
    record = _record(curve)
    a, b = span or (0.0, 0.0)
    needed = ctypes.c_size_t(256)
    for _attempt in range(2):
        out = (ctypes.c_double * needed.value)()
        code = _table_binding(record, len(record), span is None, a, b, out, len(out),
                              ctypes.byref(needed))
        if code != -3:           # -3: more breaks than `out` holds; `needed` says how many
            break
    if code != 0:
        reason = _TABLE_REASONS.get(code, f"Rust could not measure it (status {code})")
        raise ArcLengthRefused(f"arc length: this {type(curve).__name__}: {reason}")
    if span is None and out[3] == 0.0:
        closed = _sdk_closed_form(curve)
        if closed is not None:
            out[2], out[3] = closed, 1.0
    return record, out, needed.value


def _sdk_closed_form(curve):
    """The whole length openNURBS gives a curve of any class that it reads as a line (the
    chord) or an arc (radius x angle), such as a NURBS circle; else None.

    Host glue: the reading is openNURBS's own `IsLinear` and `TryGetArc`, which Rust does
    not reproduce. Rust already uses the closed form of a `LineCurve` and an `ArcCurve`.
    The retired Python route took these values for every class, and Rebuild's recorded
    results depend on them to the last bit.
    """
    try:
        if curve.IsLinear():
            a, b = curve.PointAtStart, curve.PointAtEnd
            return math.dist((a.X, a.Y, a.Z), (b.X, b.Y, b.Z))
    except Exception:  # noqa: BLE001 -- the SDK cannot answer for this curve
        pass
    try:
        arc = curve.TryGetArc()
        if arc is not None:
            return float(arc.AngleRadians) * float(arc.Radius)
    except Exception:  # noqa: BLE001 -- the SDK cannot answer for this curve
        pass
    return None


def length_of(curve, t0=None, t1=None):
    """Arc length of `curve`, or of its part between the parameters `t0` and `t1`."""
    d = curve.Domain
    a, b = sorted((d.T0 if t0 is None else float(t0), d.T1 if t1 is None else float(t1)))
    whole = abs(a - d.T0) <= _PARAM_EPS and abs(b - d.T1) <= _PARAM_EPS
    if type(curve).__name__ in ("BrepEdge", "CurveProxy"):
        # An edge's record only points at its curve, so Rust reads its NURBS form. That form
        # of an arc runs at another speed, so the range is given in its own parameters.
        edge, curve = curve, curve.ToNurbsCurve()
        if not whole:
            a, b = (_nurbs_parameter(edge, t) for t in (a, b))
    return _table(curve, None if whole else (a, b))[1][2]


def _nurbs_parameter(edge, t):
    """The parameter of `edge`'s NURBS form at the point `edge` has at `t` (host glue)."""
    d = edge.Domain
    if not d.T0 - _PARAM_EPS <= t <= d.T1 + _PARAM_EPS:
        raise ArcLengthRefused(f"arc length: this {type(edge).__name__}: {_TABLE_REASONS[-5]}")
    ok, at = edge.GetNurbsFormParameterFromCurveParameter(t)
    if not ok:
        raise ArcLengthRefused(f"arc length: this {type(edge).__name__}: openNURBS gives no "
                               f"NURBS parameter at {t!r}")
    return at


class PreparedLength:
    """The arc length of one curve, measured once for many :meth:`parameter_at` queries.

    It holds the curve's record, so later edits to the curve cannot change its answers.
    """

    __slots__ = ("total", "_args", "_keep", "_kind")

    def __init__(self, curve):
        record, table, count = _table(curve)
        breaks = (count - TABLE_HEADER - 2) // 2
        at = [ctypes.cast(ctypes.byref(table, 8 * i), _D) for i in
              (4, 4 + GL_ORDER, TABLE_HEADER, TABLE_HEADER + breaks)]
        self.total = table[2]
        self._kind = type(curve).__name__
        self._keep = table
        self._args = (record, len(record), table[0], table[1], at[2], breaks, at[3],
                      table[2], int(table[3]), at[0], at[1], GL_ORDER)

    def parameter_at(self, s, tolerance=None):
        """The parameter at arc length `s` from the curve's start."""
        return self.parameters_at((s,), tolerance)[0]

    def parameters_at(self, lengths, tolerance=None):
        """:meth:`parameter_at` for each of `lengths`, in one Rust call. A length outside
        ``[0, total]`` (beyond the tolerance) is REFUSED (ValueError), not clamped."""
        global _native_calls
        fn = _arclength_binding()
        if tolerance is None:
            tolerance = _units().document_tolerance()
        values, c_values = _doubles(float(s) for s in lengths)
        n = len(values)
        out, c_out = _doubles(bytes(8 * n))
        status = (ctypes.c_ubyte * n)()
        code = fn(*self._args, float(tolerance), c_values, n, c_out, status)
        if code != 0:
            raise ArcLengthRefused(f"arc length: Rust cannot measure this {self._kind} at "
                                   f"tolerance {tolerance!r} (status {code})")
        _native_calls += 1
        for s, state in zip(values, status):
            if state != DONE:
                raise ValueError(f"arc length {s} is outside the curve [0, {self.total}]")
        return list(out)
