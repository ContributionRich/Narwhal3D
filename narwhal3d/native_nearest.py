"""Required native curve search; Python only reads each curve's exact data once.

Display sampling (`sample`) is required Rust too, with no PointAt route. Lines, arcs and
circles get their exact target from `primitive_target`. No curve is converted to a
different NURBS.

A `NurbsCurve` is searched from its control points, weights and knots. A `LineCurve`,
`ArcCurve`, `PolylineCurve` or `PolyCurve` (what Line, Arc, Circle, Polyline, Rectangle
and Join make) is searched by ``narwhal_pure_core_nearest_on_curve_record`` from its
``Encode()`` record, read once: Rust evaluates the class's own exact data (an arc's plane,
radius and angles, a polycurve's segments) for every evaluation of every target. Only a
curve Rust cannot read (another class, or a polycurve with such a segment) keeps the
callback search, which calls PointAt and DerivativeAt back through ctypes.
"""
from __future__ import annotations
import array
import base64
import ctypes
import math
import os
from pathlib import Path
import struct
import sys
import threading
import rhino3dm as r3
_ENV = "NARWHAL_PURE_CORE"
_lock = threading.Lock()
_native_calls = _native_sample_calls = _native_many_calls = _native_callback_calls = 0
_native_record_calls = 0
_curve_cache = None
_many_signature = _many_binding = None
_D = ctypes.POINTER(ctypes.c_double)
_CALLBACK = ctypes.CFUNCTYPE(ctypes.c_int32, ctypes.c_void_p, ctypes.c_double,
                            ctypes.c_uint32, _D)
# Do not lift platform admission without actual scalar/batch/callback qualification.
BATCH_QUALIFIED_PLATFORMS = frozenset({"linux"})


class NativeNearestError(RuntimeError):
    """Required library, ABI or protocol failure (never a geometry fallback)."""


class NearestInputError(ValueError):
    """Nonfinite, malformed or resource-excessive search input."""


class SampleRefused(NativeNearestError):
    """`sample` refuses this curve by name: a class or record Rust does not sample."""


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


def _required_bindings():
    global _curve_cache
    key = os.environ.get(_ENV) or "<packaged>"
    if _curve_cache is not None and _curve_cache[0] == key:
        return _curve_cache[1]
    path = (Path(key).expanduser() if key != "<packaged>" else
            Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _curve_cache is not None and _curve_cache[0] == key:
            return _curve_cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativeNearestError("required nearest ABI version mismatch")
            scalar = lib.narwhal_pure_core_nearest_on_nurbs
            scalar.argtypes = [ctypes.c_size_t, _D, ctypes.c_size_t, _D, ctypes.c_size_t,
                               ctypes.c_ubyte, ctypes.c_ubyte, _D, _D,
                               ctypes.POINTER(ctypes.c_ubyte)]
            scalar.restype = ctypes.c_int32
            callback = lib.narwhal_pure_core_nearest_on_callbacks_v1
            callback.argtypes = [ctypes.c_double, ctypes.c_double, _D, ctypes.c_size_t,
                                 ctypes.c_size_t, ctypes.c_ubyte, _CALLBACK,
                                 ctypes.c_void_p, _D, _D, ctypes.POINTER(ctypes.c_ubyte)]
            callback.restype = ctypes.c_int32
            record = lib.narwhal_pure_core_nearest_on_curve_record
            record.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_size_t, ctypes.c_ubyte,
                               _D, ctypes.c_size_t, _D, ctypes.POINTER(ctypes.c_ubyte)]
            record.restype = ctypes.c_int32
            target = lib.narwhal_pure_core_nearest_primitive_target_v1
            target.argtypes = [_D, ctypes.c_size_t, _D, ctypes.c_double, _D]
            target.restype = ctypes.c_int32
            accepted = lib.narwhal_pure_core_nearest_accept_v1
            accepted.argtypes, accepted.restype = [_D, ctypes.c_double, _D], ctypes.c_int32
            many = getattr(lib, "narwhal_pure_core_nearest_on_nurbs_many", None)
            if many is not None:
                many.argtypes = [ctypes.c_size_t, _D, ctypes.c_size_t, _D, ctypes.c_size_t,
                                 ctypes.c_ubyte, ctypes.c_ubyte, _D, ctypes.c_size_t,
                                 _D, ctypes.POINTER(ctypes.c_ubyte)]
                many.restype = ctypes.c_int32
        except (OSError, AttributeError) as exc:
            raise NativeNearestError(f"required nearest library missing or stale: {path}: {exc}") from exc
        _curve_cache = key, (scalar, callback, many, record, target, accepted)
        return _curve_cache[1]


def _nearest_binding():
    return _required_bindings()[0]


def available():
    try:
        _required_bindings()
        return True
    except NativeNearestError:
        return False


def _point(p):
    if hasattr(p, "X"):
        return p.X, p.Y, p.Z
    return float(p[0]), float(p[1]), float(p[2])


class PackedCurve:
    """Snapshot of original homogeneous NURBS data; no geometry conversion."""
    __slots__ = ("order", "knots", "cvs", "cv_count", "rational", "closed", "_knots", "_cvs")

    def __init__(self, order, knots, cvs, rational, closed):
        if not 2 <= order <= 32 or len(cvs) % 4 or len(cvs) > 4 * (1 << 20) or len(knots) > (1 << 20) + 32:
            raise NearestInputError("nearest packed curve shape/order/resource refusal")
        self._knots = array.array("d", knots)
        self._cvs = array.array("d", cvs)
        self.order = order
        self.cv_count = len(self._cvs) // 4
        self.knots = (ctypes.c_double * len(self._knots)).from_buffer(self._knots)
        self.cvs = (ctypes.c_double * len(self._cvs)).from_buffer(self._cvs)
        self.rational, self.closed = rational, closed


class CallbackCurve:
    """Original SDK object and metadata; all numerical searching stays in Rust."""
    __slots__ = ("curve", "t0", "t1", "knots", "_knots", "span_count", "closed")

    def __init__(self, curve):
        self.curve = curve
        d = curve.Domain
        self.t0, self.t1 = float(d.T0), float(d.T1)
        try:
            values = curve.Knots
        except Exception:
            values = None
        knots = []
        if values is not None:
            try:
                for k in values:
                    if len(knots) >= 100000:
                        raise NearestInputError("nearest callback knot limit 100000")
                    knots.append(float(k))
            except NearestInputError:
                raise
            except Exception:
                knots = []
        if not knots:
            knots = _segment_breaks(curve, self.t0, self.t1)
        self._knots = array.array("d", knots)
        self.knots = (ctypes.c_double * len(knots)).from_buffer(self._knots)
        self.span_count = 1
        if not knots:
            try:
                self.span_count = max(1, int(curve.SpanCount))
            except Exception:
                self.span_count = 1
        if self.span_count > 20000:
            raise NearestInputError("nearest callback span limit 20000")
        try:
            self.closed = bool(curve.IsClosed)
        except Exception:
            self.closed = False


def _span_count(curve):
    try:
        return min(max(1, int(curve.SpanCount)), 20000)
    except Exception:  # noqa: BLE001 -- one span, as CallbackCurve takes it
        return 1


def _segment_breaks(curve, t0, t1):
    """Rust's callback brackets for a PolyCurve (polycurve_breaks.rs): its joints and its
    NURBS segments' knots in its own parameter, then the equal spans; [] when none.

    SDK glue only: the host reads the segment structure, Rust maps every number.
    """
    try:
        count = int(curve.SegmentCount)
    except Exception:
        return []
    rows, knots = array.array("d"), array.array("d")
    for i in range(min(count, 20000)):
        try:
            d = curve.SegmentDomain(i)
            seg = curve.SegmentCurve(i)
            sd = seg.Domain
            ks = getattr(seg, "Knots", None)
            ks = None if ks is None else [float(k) for k in ks]
            rows.extend((float(d.T0), float(d.T1), float(sd.T0), float(sd.T1),
                         -1.0 if ks is None else float(len(ks))))
            if ks is not None:
                knots.extend(ks)
        except Exception:
            return []
    n = len(rows) // 5
    out = array.array("d", bytes(8 * (n + len(knots) + 20000)))
    got = ctypes.c_size_t()
    code = _breaks_binding()(
        (ctypes.c_double * len(rows)).from_buffer(rows) if n else None, n,
        (ctypes.c_double * len(knots)).from_buffer(knots) if knots else None, len(knots),
        float(t0), float(t1), _span_count(curve),
        (ctypes.c_double * len(out)).from_buffer(out), len(out), ctypes.byref(got))
    if code != 0:
        raise NativeNearestError(f"native polycurve breaks protocol status {code}")
    return list(out[:got.value])


_breaks_cache = None


def _breaks_binding():
    global _breaks_cache
    key = os.environ.get(_ENV) or "<packaged>"
    if _breaks_cache is not None and _breaks_cache[0] == key:
        return _breaks_cache[1]
    path = (Path(key).expanduser() if key != "<packaged>" else
            Path(__file__).resolve().parent / "native" / _library_name())
    try:
        fn = ctypes.CDLL(str(path)).narwhal_pure_core_polycurve_callback_breaks_v1
    except (OSError, AttributeError) as exc:
        raise NativeNearestError(
            f"required polycurve breaks library missing or stale: {path}: {exc}") from exc
    fn.argtypes = [_D, ctypes.c_size_t, _D, ctypes.c_size_t, ctypes.c_double, ctypes.c_double,
                   ctypes.c_size_t, _D, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    fn.restype = ctypes.c_int32
    _breaks_cache = key, fn
    return fn


class RecordCurve:
    """A curve's encoded record (its exact data, read once), SDK `SpanCount` and `IsClosed`."""
    __slots__ = ("record", "span_count", "closed")

    def __init__(self, record, span_count, closed):
        self.record, self.span_count, self.closed = record, span_count, closed


_RECORD_CLASSES = (r3.LineCurve, r3.ArcCurve, r3.PolylineCurve, r3.PolyCurve)


def _record_rows(packed, targets):
    """Rust's ``(t, point, distance, at_end)`` for every target, or None when the export
    does not read the record (only `pack` asks that, with no targets)."""
    points = [_point(q) for q in targets]
    n = len(points)
    flat = array.array("d", (v for q in points for v in q))
    out = array.array("d", bytes(40 * n))
    ends = (ctypes.c_ubyte * n)()
    code = _required_bindings()[3](
        packed.record, len(packed.record), packed.span_count, int(packed.closed),
        (ctypes.c_double * len(flat)).from_buffer(flat) if n else None, n,
        (ctypes.c_double * len(out)).from_buffer(out) if n else None, ends)
    if code == 1:
        return None
    if code != 0:
        _result(code, (), 0)
    return [_result(0, out[5 * i:5 * i + 5], ends[i]) for i in range(n)]


def _record_curve(curve):
    """`RecordCurve` for a curve Rust reads, or None (the callback search answers it)."""
    try:
        if not curve.IsValid:
            return None
        span_count = int(curve.SpanCount)
        packed = RecordCurve(base64.b64decode(curve.Encode()["data"]), span_count,
                             bool(curve.IsClosed))
    except Exception:  # noqa: BLE001 -- the callback search answers it
        return None
    if not 1 <= span_count <= 20000:
        return None
    return packed if _record_rows(packed, ()) is not None else None


def pack(curve):
    """Original NURBS data, a curve's record for Rust, or the ORIGINAL SDK object for
    callbacks (only a curve Rust cannot read)."""
    _required_bindings()
    if isinstance(curve, _RECORD_CLASSES):
        packed = _record_curve(curve)
        return packed if packed is not None else CallbackCurve(curve)
    if not isinstance(curve, r3.NurbsCurve) or int(curve.Order) > 32:
        return CallbackCurve(curve)
    if len(curve.Points) > 1 << 20:
        raise NearestInputError("nearest control-point resource limit")
    order, rational, knots, cvs = _nurbs_data().arrays(curve)   # homogeneous CVs
    return PackedCurve(order, knots, cvs, rational, bool(curve.IsClosed))


def _search_many_binding():
    global _many_signature, _many_binding
    if sys.platform not in BATCH_QUALIFIED_PLATFORMS:
        return None
    fn = _required_bindings()[2]
    if fn is None:
        raise NativeNearestError("required qualified nearest batch export missing")
    _many_signature, _many_binding = os.environ.get(_ENV) or "<packaged>", fn
    return fn


def batch_capability():
    if sys.platform not in BATCH_QUALIFIED_PLATFORMS:
        return f"not qualified on {sys.platform}; Near searches each query"
    _search_many_binding()
    return "qualified"


def _status(code):
    if code == -2:
        raise NearestInputError("native nearest refused nonfinite/malformed input or work budget")
    if code != 0:
        raise NativeNearestError(f"native nearest protocol status {code}")


def _result(code, out, end):
    _status(code)
    if not all(map(math.isfinite, out)) or end not in (0, 1):
        raise NativeNearestError("native nearest invalid result protocol")
    return out[0], (out[1], out[2], out[3]), out[4], bool(end)


def primitive_target(data, query, tolerance):
    """``(target, ambiguous)`` for a line's, arc's or circle's `data` (nearest._primitive).

    `target` is None when every point is equally near, or a line has no length."""
    out = (ctypes.c_double * 3)()
    code = _required_bindings()[4]((ctypes.c_double * len(data))(*data), len(data),
                                   (ctypes.c_double * 3)(*query), tolerance, out)
    if code in (1, 2):
        return None, code == 1
    _status(code)
    return tuple(out), False


def accept(found, target, query, tolerance):
    """``(reached, distance)``: whether `found` is `target`, and how far `query` is."""
    out = ctypes.c_double()
    code = _required_bindings()[5]((ctypes.c_double * 9)(*found, *target, *query),
                                   tolerance, ctypes.byref(out))
    if code != 1:
        _status(code)
    return code == 1, out.value


def _callback_search(packed, target):
    global _native_callback_calls
    failures = []
    def evaluate(context, t, order, output):
        try:
            if order == 0:
                values = _point(packed.curve.PointAt(t))
            elif order == 2:
                try:
                    derivatives = packed.curve.DerivativeAt(t, 2)
                except Exception:
                    return 1  # Original Newton stops here; not an error/replay.
                if derivatives is None or len(derivatives) < 3:
                    return 1
                values = tuple(v for p in derivatives[:3] for v in _point(p))
            else:
                raise NativeNearestError(f"unexpected native SDK derivative order {order}")
            for i, v in enumerate(values):
                output[i] = v
            return 0
        except BaseException as exc:
            failures.append(exc)
            return -4
    callback = _CALLBACK(evaluate)  # Strong references live for the synchronous C call.
    point = (ctypes.c_double * 3)(*_point(target))
    out, end = (ctypes.c_double * 5)(), ctypes.c_ubyte()
    code = _required_bindings()[1](packed.t0, packed.t1, packed.knots,
        len(packed.knots), packed.span_count, int(packed.closed), callback, None,
        point, out, ctypes.byref(end))
    if failures:
        raise failures[0]
    result = _result(code, out, end.value)
    _native_callback_calls += 1
    return result


def search(packed, target):
    """Required original-curve search; errors explicit, never None for replay."""
    global _native_calls, _native_record_calls
    if isinstance(packed, RecordCurve):
        rows = _record_rows(packed, [target])
        if rows is None:
            raise NativeNearestError("native nearest no longer reads a packed record")
        _native_record_calls += 1
        return rows[0]
    if isinstance(packed, CallbackCurve):
        return _callback_search(packed, target)
    if not isinstance(packed, PackedCurve):
        raise NativeNearestError("nearest search requires packed original curve")
    point = (ctypes.c_double * 3)(*_point(target))
    out, end = (ctypes.c_double * 5)(), ctypes.c_ubyte()
    code = _nearest_binding()(packed.order, packed.knots, len(packed.knots), packed.cvs,
        packed.cv_count, int(packed.rational), int(packed.closed), point, out, ctypes.byref(end))
    result = _result(code, out, end.value)
    _native_calls += 1
    return result


def search_many(packed, targets):
    """Qualified NURBS batch or required native scalar calls; no Python math."""
    global _native_many_calls, _native_record_calls
    if isinstance(packed, (RecordCurve, CallbackCurve)):
        bounded = []
        for q in targets:
            if len(bounded) >= 100000:
                raise NearestInputError("nearest batch target limit 100000")
            bounded.append(q)
        if isinstance(packed, CallbackCurve):
            return [search(packed, q) for q in bounded]
        rows = _record_rows(packed, bounded)
        if rows is None:
            raise NativeNearestError("native nearest no longer reads a packed record")
        _native_record_calls += 1
        return rows
    fn = _search_many_binding()
    if fn is None:
        return None  # Platform routing only; caller performs required native scalar calls.
    if not isinstance(packed, PackedCurve):
        raise NativeNearestError("nearest batch requires packed original curve")
    points = []
    for q in targets:
        if len(points) >= 100000:
            raise NearestInputError("nearest batch target limit 100000")
        point = _point(q)
        if not all(map(math.isfinite, point)):
            raise NearestInputError("nearest target must be finite")
        points.append(point)
    flat = array.array("d", (v for q in points for v in q))
    n = len(points)
    out = array.array("d", bytes(40 * n))
    at_end = (ctypes.c_ubyte * n)()
    code = fn(packed.order, packed.knots, len(packed.knots), packed.cvs, packed.cv_count,
              int(packed.rational), int(packed.closed),
              (ctypes.c_double * len(flat)).from_buffer(flat), n,
              (ctypes.c_double * len(out)).from_buffer(out), at_end)
    if code != 0:
        _result(code, (), 0)
    rows = [_result(0, out[5*i:5*i+5], at_end[i]) for i in range(n)]
    _native_many_calls += 1
    return rows


# Display samples (native/pure_core/src/nearest.rs narwhal_pure_core_sample_nurbs and
# native/pure_core/src/line_samples.rs): `bridge.sample_curve_xyz`'s points, uniform in the
# curve's own parameter (`T0 + span * i / n`, Python's float order), evaluated in Rust with
# openNURBS's own operation order (eb92af3, the commit rhino3dm 8.35.0 pins). This is the
# only route: the PointAt sampling twin is retired, and the SDK's PointAt bits on the witness
# curves are frozen in native/pure_core/tests/sample_witnesses.rs. The samples are for
# DISPLAY (previews, wireframes, snap targets), never document geometry.
#
# * NurbsCurve: its knots and homogeneous control points (`narwhal_pure_core_sample_nurbs`);
# * LineCurve: its ends, read through ``curve.Line`` (which keeps a -0.0 that the evaluated
#   PointAtStart/PointAtEnd lose), and the domain (`narwhal_pure_core_line_samples`);
# * PolylineCurve: its Encode() record, the only place rhino3dm exposes its parameters
#   (`narwhal_pure_core_polyline_samples`);
# * PolyCurve and ArcCurve: their Encode() records (`narwhal_pure_core_polycurve_samples`);
#   a polycurve's record holds every segment's, and an arc is its plane, radius and angle
#   interval, evaluated as ON_ArcCurve::Evaluate at the arc's own parameter;
# * BrepEdge: its own Encode() record (which 3-D curve, reversed or not, the part used and
#   its domain) and its Brep's (`BrepRecord`, encoded once for all its edges), evaluated as
#   ON_CurveProxy::Evaluate over the untrimmed curve (`narwhal_pure_core_brep_edge_samples`).
#
# The record route costs one Encode() a call, which scales with the curve (MEASURED,
# i7-9700K: ~4.8 us a cubic segment, ~0.36 us a polyline point); there is no span budget and
# no other route. A curve of any other class, a record Rust does not read, a request above
# SAMPLE_MAX_INTERVALS or a missing library is refused by name.
SAMPLE_MAX_INTERVALS = 1 << 20
_sample_cache = None            # (library key, (nurbs, line, polyline, record, edge))
_native_line_calls = _native_polyline_sample_calls = _native_polycurve_sample_calls = 0
_native_arc_sample_calls = _native_edge_sample_calls = 0


class BrepRecord:
    """A Brep's Encode() record, read on first use and shared by all its edges' samples."""
    __slots__ = ("brep", "_data")

    def __init__(self, brep):
        self.brep, self._data = brep, None

    @property
    def data(self):
        if self._data is None:
            self._data = base64.b64decode(self.brep.Encode()["data"])
        return self._data


def _sample_bindings():
    """The five required sample exports; NativeNearestError when the library lacks one."""
    global _sample_cache
    key = os.environ.get(_ENV) or "<packaged>"
    cache = _sample_cache
    if cache is not None and cache[0] == key:
        return cache[1]
    path = (Path(key).expanduser() if key != "<packaged>" else
            Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        try:
            lib = ctypes.CDLL(str(path))
            nurbs = lib.narwhal_pure_core_sample_nurbs
            line = lib.narwhal_pure_core_line_samples
            polyline = lib.narwhal_pure_core_polyline_samples
            record = lib.narwhal_pure_core_polycurve_samples
            edge = lib.narwhal_pure_core_brep_edge_samples
        except (OSError, AttributeError) as exc:
            raise NativeNearestError(
                f"required curve sample library missing or stale: {path}: {exc}") from exc
        nurbs.argtypes = [ctypes.c_size_t, _D, ctypes.c_size_t, _D, ctypes.c_size_t,
                          ctypes.c_ubyte, ctypes.c_double, ctypes.c_double, ctypes.c_size_t,
                          _D, ctypes.c_size_t]
        line.argtypes = [_D, ctypes.c_double, ctypes.c_double, ctypes.c_size_t, _D,
                         ctypes.c_size_t]
        for fn in (polyline, record):
            fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_size_t, _D,
                           ctypes.c_size_t]
        edge.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t,
                         ctypes.c_size_t, _D, ctypes.c_size_t]
        for fn in (nurbs, line, polyline, record, edge):
            fn.restype = ctypes.c_int32
        _sample_cache = key, (nurbs, line, polyline, record, edge)
        return _sample_cache[1]


def _sample_status(code, kind):
    """Raise, by name, for a sample export's refusal."""
    if code == 1:
        raise SampleRefused(f"display sampling refused: Rust does not read this {kind} record")
    if code == -2:
        raise NearestInputError(
            f"display sampling refused: the {kind} has a non-finite, empty or overflowing "
            "domain or value")
    raise NativeNearestError(f"display sampling protocol status {code} for a {kind}")


def sample(curve, n, brep=None):
    """``(x, y, z)`` display samples at ``T0 + (T1 - T0) * i / n`` for i in 0..n, in Rust.

    A NurbsCurve, LineCurve, PolylineCurve, PolyCurve or ArcCurve, or a BrepEdge with its
    `brep` (a `BrepRecord`), each point bit-identical to ``curve.PointAt`` at the same
    parameter. Anything else (another curve class, a record
    Rust does not read: SampleRefused; ``n`` outside 1..SAMPLE_MAX_INTERVALS or a domain whose
    parameters overflow: NearestInputError; a missing library: NativeNearestError) raises:
    there is no other sampling route.
    """
    global _native_sample_calls, _native_line_calls, _native_polyline_sample_calls
    global _native_polycurve_sample_calls, _native_arc_sample_calls, _native_edge_sample_calls
    n = int(n)
    if not 1 <= n <= SAMPLE_MAX_INTERVALS:
        raise NearestInputError(
            f"display sampling refused: {n} intervals is outside 1..{SAMPLE_MAX_INTERVALS}")
    nurbs_fn, line_fn, polyline_fn, record_fn, edge_fn = _sample_bindings()
    out = array.array("d", bytes(8 * 3 * (n + 1)))
    c_out = (ctypes.c_double * len(out)).from_buffer(out)
    kind = type(curve)
    if kind is r3.LineCurve:
        line, d = curve.Line, curve.Domain
        a, b = line.From, line.To
        ends = (ctypes.c_double * 6)(a.X, a.Y, a.Z, b.X, b.Y, b.Z)
        code = line_fn(ends, float(d.T0), float(d.T1), n, c_out, len(out))
        name = "line"
    elif kind in (r3.PolylineCurve, r3.PolyCurve, r3.ArcCurve):
        record = base64.b64decode(curve.Encode()["data"])
        fn = polyline_fn if kind is r3.PolylineCurve else record_fn
        code = fn(record, len(record), n, c_out, len(out))
        name = kind.__name__
    elif kind is r3.BrepEdge:
        if not isinstance(brep, BrepRecord):
            raise SampleRefused("display sampling refused: a BrepEdge is sampled with its "
                                "Brep's record (BrepRecord)")
        edge = base64.b64decode(curve.Encode()["data"])
        data = brep.data
        code = edge_fn(data, len(data), edge, len(edge), n, c_out, len(out))
        name = "BrepEdge"
    elif isinstance(curve, r3.NurbsCurve):
        order, rational, knots, cvs = _nurbs_data().arrays(curve)   # homogeneous CVs
        d = curve.Domain
        code = nurbs_fn(order, (ctypes.c_double * len(knots)).from_buffer(knots), len(knots),
                        (ctypes.c_double * len(cvs)).from_buffer(cvs), len(cvs) // 4,
                        int(rational), float(d.T0), float(d.T1), n, c_out, len(out))
        name = "NurbsCurve"
    else:
        raise SampleRefused(f"display sampling refused: Rust does not sample a {kind.__name__}")
    if code != 0:
        _sample_status(code, name)
    if not all(map(math.isfinite, out)):
        raise NativeNearestError(f"display sampling returned a non-finite {name} point")
    if kind is r3.LineCurve:
        _native_line_calls += 1
    elif kind is r3.PolylineCurve:
        _native_polyline_sample_calls += 1
    elif kind is r3.PolyCurve:
        _native_polycurve_sample_calls += 1
    elif kind is r3.ArcCurve:
        _native_arc_sample_calls += 1
    elif kind is r3.BrepEdge:
        _native_edge_sample_calls += 1
    else:
        _native_sample_calls += 1
    return list(zip(out[0::3], out[1::3], out[2::3]))


def _packed(points):
    return b"".join(struct.pack("<3d", *p) for p in points)


# Curve offsets (narwhal_pure_core_curve_offset_v1, native/pure_core/src/curve_offset.rs): the
# whole Offset dispatch (lines, arcs, circles, polylines, line/arc polycurves, corners, caps,
# Loose, the free-form fit and the side rule) is Rust. The host only converts the curve to and
# from rhino3dm. The library is required; there is no other route.
OFFSET_LOOSE, OFFSET_TRIM, OFFSET_BOTH_SIDES, OFFSET_RAW_NORMAL, OFFSET_SIGNED = 1, 2, 4, 8, 16
OFFSET_CORNERS = {"Sharp": 0, "Chamfer": 1, "Round": 2, "Smooth": 3}
OFFSET_CAPS = {"None": 0, "Flat": 1, "Round": 2}
_offset_fn = None
_native_offset_calls = 0


def _offset_binding():
    global _offset_fn
    with _lock:
        if _offset_fn is None:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_curve_offset_v1
            except (AttributeError, OSError) as exc:
                raise NativeNearestError(
                    f"required curve offset export missing: {path}: {exc}") from exc
            fn.argtypes = [ctypes.c_uint32, ctypes.c_uint32, _D, ctypes.c_size_t, _D,
                           ctypes.c_size_t, ctypes.c_double, _D, _D, ctypes.c_uint32,
                           ctypes.c_uint32, ctypes.c_uint32, ctypes.c_double, _D,
                           ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t,
                           ctypes.POINTER(ctypes.c_uint64)]
            fn.restype = ctypes.c_int32
            _offset_fn = fn
        return _offset_fn


def _offset_curve_of(kind, degree, rational, knots, cvs):
    pts = [r3.Point3d(*cvs[i:i + 3]) for i in range(0, len(cvs), 4)]
    if kind == 1:
        return r3.LineCurve(pts[0], pts[1])
    if kind == 3:
        return r3.PolylineCurve(pts)
    out = r3.NurbsCurve(3, bool(rational), degree + 1, len(pts))
    for i in range(len(pts)):
        out.Points[i] = r3.Point4d(*cvs[4 * i:4 * i + 4])
    for i, k in enumerate(knots):
        out.Knots[i] = k
    return out


def _offset_objects(data):
    """`curve_offset::serialize` -> rhino3dm curves (a joined object is one PolyCurve)."""
    at, objects = 1, []
    for _ in range(int(data[0])):
        segments, count = [], int(data[at])
        at += 1
        for _ in range(count):
            kind, degree, rational, nk, nc = (int(v) for v in data[at:at + 5])
            knots, cvs = data[at + 5:at + 5 + nk], data[at + 5 + nk:at + 5 + nk + 4 * nc]
            at += 5 + nk + 4 * nc
            segments.append(_offset_curve_of(kind, degree, rational, knots, cvs))
        if len(segments) == 1:
            objects.append(segments[0])
        else:
            joined = r3.PolyCurve()
            for seg in segments:
                joined.Append(seg)
            objects.append(joined)
    return objects, data[at:at + 3]


def curve_offset(curve, distance, *, normal=None, side=None, corner="Sharp", cap="None",
                 flags=0, tolerance=1e-3):
    """One Rust offset of `curve`: ``(objects, text, exact, deviation, circle_radius)``, or
    raises ValueError with Rust's reason. `text` is the result-line suffix (`run`) or the
    warning (OFFSET_RAW_NORMAL / OFFSET_SIGNED)."""
    global _native_offset_calls
    order, rational, knots, cvs = _nurbs_data().arrays(curve.ToNurbsCurve())
    fn = _offset_binding()
    vec = lambda v: None if v is None else (ctypes.c_double * 3)(*map(float, v))  # noqa: E731
    k = (ctypes.c_double * len(knots))(*knots)
    c = (ctypes.c_double * len(cvs))(*cvs)
    room, text_room = 4096, 1024
    for _ in range(2):
        out = (ctypes.c_double * room)()
        text = ctypes.create_string_buffer(text_room)
        lens = (ctypes.c_uint64 * 2)()
        code = fn(order, int(rational), k, len(knots), c, len(cvs) // 4, float(distance),
                  vec(normal), vec(side), OFFSET_CORNERS[corner], OFFSET_CAPS[cap], flags,
                  float(tolerance), out, room, text, text_room, lens)
        if code != 4:
            break
        room, text_room = max(room, int(lens[0])), max(text_room, int(lens[1]))
    _native_offset_calls += 1
    message = text.raw[:lens[1]].decode()
    if code == 1:
        raise ValueError(message)
    if code != 0:
        raise NativeNearestError(f"curve offset protocol status {code}")
    objects, (exact, deviation, radius) = _offset_objects(out[:lens[0]])
    return objects, message, bool(exact), deviation, (None if math.isnan(radius) else radius)


# Join's chain assembly (narwhal_pure_core_join_chain_v1, native/pure_core/src/curve_join.rs):
# the joined polyline or polycurve of one `joinchain` chain is built in Rust; the host only
# converts curves. The library is required.
_join_fn = None


def _join_binding():
    global _join_fn
    with _lock:
        if _join_fn is None:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_join_chain_v1
            except (AttributeError, OSError) as exc:
                raise NativeNearestError(f"required join export missing: {path}: {exc}") from exc
            fn.argtypes = [_D, ctypes.c_size_t, ctypes.c_double, _D, ctypes.c_size_t,
                           ctypes.POINTER(ctypes.c_uint64)]
            fn.restype = ctypes.c_int32
            _join_fn = fn
        return _join_fn


def _segments(geom):
    if isinstance(geom, r3.PolyCurve):
        geom = geom.Duplicate()
        geom.RemoveNesting()
        return [geom.SegmentCurve(i) for i in range(geom.SegmentCount)]
    return [geom]


def join_chain(members, tolerance):
    """The joined curve of one chain of ``(curve, reverse)`` members, or None."""
    data = [float(len(members))]
    for geom, reverse in members:
        segments = _segments(geom)
        data += [1.0 if reverse else 0.0, float(len(segments))]
        for seg in segments:
            kind = 1 if isinstance(seg, r3.LineCurve) else 3 if isinstance(seg, r3.PolylineCurve) else 0
            order, rational, knots, cvs = _nurbs_data().arrays(seg.ToNurbsCurve())
            data += [kind, order - 1, float(rational), len(knots), len(cvs) // 4, *knots, *cvs]
    fn, buf = _join_binding(), (ctypes.c_double * len(data))(*data)
    room, length = 4096, ctypes.c_uint64()
    for _ in range(2):
        out = (ctypes.c_double * room)()
        code = fn(buf, len(data), float(tolerance), out, room, ctypes.byref(length))
        if code != 4:
            break
        room = int(length.value)
    if code == 1:
        return None
    if code != 0:
        raise NativeNearestError(f"join chain protocol status {code}")
    return _offset_objects(out[:length.value])[0][0]


# Surface offsets (narwhal_pure_core_surface_offset, native/pure_core/src/surface_offset.rs):
# OffsetSrf's refinement loop for a NurbsSurface read from its Encode() record,
# with openNURBS's Evaluate, EvNormal and InsertKnot (eb92af3) in Rust. This is the only route:
# the Python twin is retired, and its answers on rhino3dm 8.35.0 Linux x86_64 are frozen as Rust
# fixtures (tests/fixtures/surface_offset_random_linux.txt). The library is required; a surface
# Rust cannot decide is refused by name, never offset another way.
_SURFACE_OFFSET_ROOM = 1 << 19     # bytes of the first record buffer
_SURFACE_OFFSET_LIMIT = 1 << 28    # bytes of the largest record taken from the export (4M
                                   # rational control points, MAX_SURFACE_CVS)
_SURFACE_FIT, _SURFACE_DECLINED, _SURFACE_FOLDED, _SURFACE_ROOM, _SURFACE_APPROXIMATE = 0, 1, 3, 4, 5
_SURFACE_TOO_LARGE = -3
SURFACE_OFFSET_FOLDED = ("offset inverts the surface (|distance| exceeds the radius of "
                         "curvature); refused")
SURFACE_OFFSET_DECLINED = ("surface offset refused: the surface has a zero weight, an "
                           "evaluation that is not finite, or a shape the exact route does "
                           "not read")
SURFACE_OFFSET_TOO_LARGE = ("surface offset refused: refining the surface would pass the "
                            "control point limit")
_surface_offset_fn = None
_native_surface_offset_calls = 0


def _surface_offset_binding():
    global _surface_offset_fn
    fn = _surface_offset_fn
    if fn is not None:
        return fn
    with _lock:
        if _surface_offset_fn is None:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_surface_offset
            except (AttributeError, OSError) as exc:
                raise NativeNearestError(
                    f"required surface offset export missing: {path}: {exc}") from exc
            fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_double,
                           ctypes.c_double, ctypes.c_uint32, ctypes.c_char_p,
                           ctypes.c_size_t, ctypes.POINTER(ctypes.c_uint64), _D]
            fn.restype = ctypes.c_int32
            _surface_offset_fn = fn
        return _surface_offset_fn


def surface_offset_fit(surface, distance, tolerance, max_refine):
    """OffsetSrf's fitted offset of a `NurbsSurface` along its normal, in Rust: ``(offset
    surface, deviation, within tolerance)``, or ``(None, reason, False)`` when Rust refuses it
    by name (SURFACE_OFFSET_FOLDED / SURFACE_OFFSET_DECLINED / SURFACE_OFFSET_TOO_LARGE)."""
    global _native_surface_offset_calls
    distance, tolerance, max_refine = float(distance), float(tolerance), int(max_refine)
    if (not isinstance(surface, r3.NurbsSurface) or not math.isfinite(distance)
            or abs(distance) < 1e-15 or math.isnan(tolerance) or not 0 <= max_refine <= 10):
        raise ValueError("surface offset needs a NurbsSurface, a finite non-zero distance, "
                         "a tolerance and 0..10 refinement rounds")
    fn = _surface_offset_binding()
    encoded = surface.Encode()
    record = base64.b64decode(encoded["data"])
    room = _SURFACE_OFFSET_ROOM
    for _ in range(2):
        out = ctypes.create_string_buffer(room)
        length = ctypes.c_uint64()
        deviation = ctypes.c_double()
        code = fn(record, len(record), distance, tolerance, max_refine, out, room,
                  ctypes.byref(length), ctypes.byref(deviation))
        if code != _SURFACE_ROOM:
            break
        if not room < length.value <= _SURFACE_OFFSET_LIMIT:
            raise NativeNearestError(f"surface offset room protocol {length.value}")
        room = length.value
    _native_surface_offset_calls += 1
    if code == _SURFACE_FOLDED:
        return None, SURFACE_OFFSET_FOLDED, False
    if code == _SURFACE_DECLINED:
        return None, SURFACE_OFFSET_DECLINED, False
    if code == _SURFACE_TOO_LARGE:
        return None, SURFACE_OFFSET_TOO_LARGE, False
    if code not in (_SURFACE_FIT, _SURFACE_APPROXIMATE) or not 0 < length.value <= room:
        raise NativeNearestError(f"surface offset protocol status {code}")
    result = r3.CommonObject.Decode({**encoded, "data": base64.b64encode(
        out.raw[:length.value]).decode("ascii")})
    if not isinstance(result, r3.NurbsSurface):
        raise NativeNearestError("surface offset record does not decode to a NurbsSurface")
    return result, deviation.value, code == _SURFACE_FIT


# Surface display grids (narwhal_pure_core_surface_grid, native/pure_core/src/surface_offset.rs):
# `bridge._build_grid`'s PointAt / NormalAt at every node of a display grid, read from the
# surface's Encode() record (an ON_NurbsSurface, ON_PlaneSurface, ON_RevSurface or ON_Extrusion)
# with openNURBS's Evaluate and ON_Surface::EvNormal (and its singular-point branch) ported.
# This is the only route: the Python twin is retired, and its answers on rhino3dm 8.35.0 Linux
# x86_64 are frozen as Rust fixtures (native/pure_core/tests/surface_records_frozen.rs). The
# library is required; a surface Rust cannot evaluate is refused by name, and the display draws
# no grid for it. A BrepFace goes through its UnderlyingSurface only where the face evaluates
# and closes as that surface (openNURBS may hold it transposed).
_SURFACE_GRID_NOT_RECOGNISED = 1
_SURFACE_GRID_MAX_NODES = 1 << 20
SURFACE_GRID_UNREAD = ("no display grid: the surface record is not a NURBS, plane, revolved or "
                       "extrusion surface the display reads, or Rust cannot evaluate it exactly")
SURFACE_GRID_TOO_LARGE = "no display grid: more nodes than the surface grid export evaluates"
_surface_grid_fn = None
_native_surface_grid_calls = 0


class SurfaceGridRefused(ValueError):
    """A surface whose display grid Rust refuses; the message names why."""


def _surface_grid_binding():
    global _surface_grid_fn
    fn = _surface_grid_fn
    if fn is not None:
        return fn
    with _lock:
        if _surface_grid_fn is None:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_surface_grid
            except (AttributeError, OSError) as exc:
                raise NativeNearestError(
                    f"required surface grid export missing: {path}: {exc}") from exc
            fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, _D, ctypes.c_size_t, _D,
                           ctypes.c_size_t, _D, _D, ctypes.c_size_t]
            fn.restype = ctypes.c_int32
            _surface_grid_fn = fn
        return _surface_grid_fn


def _surface_grid_call(fn, surface, us, vs):
    """``(points, normals)`` rows of ``(x, y, z)`` for `surface`'s record; raises
    SurfaceGridRefused, by name."""
    # ctypes allocation/response validation must remain on the host side.
    us, vs = [float(u) for u in us], [float(v) for v in vs]
    nu, nv = len(us), len(vs)
    if not nu or not nv or not all(math.isfinite(x) for x in us + vs):
        raise ValueError(f"surface grid: bad parameters ({nu} x {nv})")
    if nu * nv > _SURFACE_GRID_MAX_NODES:
        raise SurfaceGridRefused(SURFACE_GRID_TOO_LARGE)
    record = base64.b64decode(surface.Encode()["data"])
    points = array.array("d", bytes(24 * nu * nv))
    normals = array.array("d", bytes(24 * nu * nv))
    code = fn(record, len(record), (ctypes.c_double * nu)(*us), nu, (ctypes.c_double * nv)(*vs),
              nv, (ctypes.c_double * len(points)).from_buffer(points),
              (ctypes.c_double * len(normals)).from_buffer(normals), len(points))
    if code == _SURFACE_GRID_NOT_RECOGNISED:
        raise SurfaceGridRefused(SURFACE_GRID_UNREAD)
    if code != 0:
        raise NativeNearestError(f"surface grid export failed with status {code}")

    def rows(flat):
        it = iter(flat)
        nodes = list(zip(it, it, it))
        return [nodes[i * nv:(i + 1) * nv] for i in range(nu)]
    return rows(points), rows(normals)


def surface_grid(surface, us, vs):
    """PointAt / NormalAt at every node of `us` x `vs`, as ``(points, normals)`` rows of
    ``(x, y, z)``, for a NurbsSurface, PlaneSurface, RevSurface or Extrusion, or a BrepFace that
    evaluates as its underlying surface, evaluated in Rust. Raises SurfaceGridRefused, by
    name, for a surface Rust cannot evaluate; there is no fallback route."""
    global _native_surface_grid_calls
    fn = _surface_grid_binding()
    face = isinstance(surface, r3.BrepFace)
    # rhino3dm hands a face's surface back as a plain Surface; its record still names its class.
    source = surface.UnderlyingSurface() if face else surface
    if not isinstance(source, (r3.Surface, r3.Extrusion)):
        raise SurfaceGridRefused(SURFACE_GRID_UNREAD)
    if face and not _face_is_its_surface(surface, source):
        raise SurfaceGridRefused(SURFACE_DISPLAY_TRANSPOSED)
    got = _surface_grid_call(fn, source, us, vs)
    _native_surface_grid_calls += 1
    return got


# Single untrimmed surface parameter samples (narwhal_pure_core_surface_samples_v1,
# native/pure_core/src/surface_offset.rs): exact point, raw dP/du, raw dP/dv, and
# oriented unit normal at up to 32 raw (u, v) pairs. Required native export; never
# falls back to Python evaluation or finite differences.
_SURFACE_SAMPLES_MAX_PAIRS = 32
_surface_samples_v1_fn = None


class SurfaceSamplesRefused(ValueError):
    """A surface whose exact derivative samples Rust refuses; the message names why."""


def _surface_samples_v1_binding():
    global _surface_samples_v1_fn
    fn = _surface_samples_v1_fn
    if fn is not None:
        return fn
    with _lock:
        if _surface_samples_v1_fn is None:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_surface_samples_v1
            except (AttributeError, OSError) as exc:
                raise NativeNearestError(
                    f"required surface samples export missing: {path}: {exc}") from exc
            fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, _D, ctypes.c_size_t, _D,
                           ctypes.c_size_t]
            fn.restype = ctypes.c_int32
            _surface_samples_v1_fn = fn
        return _surface_samples_v1_fn


def surface_samples_v1(surface, raw_uvs):
    """Evaluate exact [P.xyz, dPdu.xyz, dPdv.xyz, N.xyz] at up to 32 raw (u, v) pairs
    via `narwhal_pure_core_surface_samples_v1`. Raises SurfaceSamplesRefused or
    NativeNearestError by name; no Python fallback."""
    fn = _surface_samples_v1_binding()
    face = isinstance(surface, r3.BrepFace)
    source = surface.UnderlyingSurface() if face else surface
    if not isinstance(source, (r3.Surface, r3.Extrusion)):
        raise SurfaceSamplesRefused("requires_single_untrimmed_surface")
    if face and not _face_is_its_surface(surface, source):
        raise SurfaceSamplesRefused(SURFACE_DISPLAY_TRANSPOSED)
    flat_uvs = [float(x) for x in raw_uvs]
    if not flat_uvs or len(flat_uvs) % 2 != 0:
        raise SurfaceSamplesRefused("invalid_surface_sample_pairs")
    pair_count = len(flat_uvs) // 2
    if pair_count > _SURFACE_SAMPLES_MAX_PAIRS:
        raise SurfaceSamplesRefused("surface_sample_limit_exceeded")
    record = base64.b64decode(source.Encode()["data"])
    out = array.array("d", bytes(8 * 12 * pair_count))
    code = fn(record, len(record), (ctypes.c_double * len(flat_uvs))(*flat_uvs),
              pair_count, (ctypes.c_double * len(out)).from_buffer(out), len(out))
    if code == _SURFACE_GRID_NOT_RECOGNISED:
        raise SurfaceSamplesRefused("surface_samples_declined")
    if code == -2:
        raise SurfaceSamplesRefused("surface_samples_out_of_domain_or_nonfinite")
    if code == -3:
        raise SurfaceSamplesRefused("surface_samples_size_refused")
    if code != 0:
        raise NativeNearestError(f"surface samples export failed with status {code}")
    return list(out)


# Surface display parameters (narwhal_pure_core_surface_display_params,
# native/pure_core/src/surface_display.rs): `bridge._surface_axis_params`, the display grid
# lines of a NurbsSurface, PlaneSurface, RevSurface or Extrusion along one direction, read from
# its Encode() record with openNURBS's IsoCurve / IsClosed / Evaluate ported. This is the only
# route: the Python twin is retired, and its answers on rhino3dm 8.35.0 Linux x86_64 are frozen
# as Rust fixtures (native/pure_core/tests/surface_records_frozen.rs). The library is required;
# a surface Rust cannot place is refused by name, and the display draws no grid for it.
# A BrepFace goes through its UnderlyingSurface only where the face evaluates and closes as
# that surface (openNURBS may hold it transposed).
_SURFACE_DISPLAY_NOT_RECOGNISED, _SURFACE_DISPLAY_ROOM = 1, 4
# Host allocation bound: source CVs/knots are bounded at 2**20, with at most
# one rounded segment count per span plus the existing 200 turn samples.
_SURFACE_DISPLAY_MAX_PARAMS = (3 << 20) + 1024
SURFACE_DISPLAY_UNREAD = ("no display grid: the surface record is not a NURBS, plane, "
                          "revolved or extrusion surface the display reads, or Rust cannot "
                          "place its lines exactly")
SURFACE_DISPLAY_TRANSPOSED = ("no display grid: the face does not evaluate or close as its "
                              "underlying surface (held transposed)")
SURFACE_DISPLAY_BAD_RESPONSE = "no display grid: the surface display export answered out of bounds"
_surface_display_fn = None
_native_surface_display_calls = 0


class SurfaceDisplayRefused(ValueError):
    """A surface whose display grid lines Rust refuses; the message names why."""


def _surface_display_binding():
    global _surface_display_fn
    fn = _surface_display_fn
    if fn is not None:
        return fn
    with _lock:
        if _surface_display_fn is None:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_surface_display_params
            except (AttributeError, OSError) as exc:
                raise NativeNearestError(
                    f"required surface display export missing: {path}: {exc}") from exc
            fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32,
                           ctypes.c_double, ctypes.c_uint8, _D, ctypes.c_size_t,
                           ctypes.POINTER(ctypes.c_size_t)]
            fn.restype = ctypes.c_int32
            _surface_display_fn = fn
        return _surface_display_fn


def _surface_display_call(fn, surface, direction, tolerance, knots_visible):
    """The parameters for `surface` (an ON_NurbsSurface, ON_PlaneSurface, ON_RevSurface or
    ON_Extrusion record) along `direction`; raises SurfaceDisplayRefused, by name."""
    # ctypes allocation/response validation must remain on the host side.
    tolerance = float(tolerance)
    if direction not in (0, 1) or knots_visible not in (0, 1) or not math.isfinite(tolerance):
        raise ValueError(f"surface display: bad direction {direction!r} or tolerance {tolerance!r}")
    record = base64.b64decode(surface.Encode()["data"])
    capacity = 1024
    for _attempt in range(2):
        out = (ctypes.c_double * capacity)()
        count = ctypes.c_size_t(0)
        code = fn(record, len(record), int(direction), float(tolerance), int(knots_visible),
                  out, capacity, ctypes.byref(count))
        if code == 0:
            if not 2 <= count.value <= capacity:
                break
            values = list(out[:count.value])
            if not all(math.isfinite(t) for t in values):
                break
            return values
        if code == _SURFACE_DISPLAY_NOT_RECOGNISED:
            raise SurfaceDisplayRefused(SURFACE_DISPLAY_UNREAD)
        if code != _SURFACE_DISPLAY_ROOM:
            raise NativeNearestError(f"surface display export failed with status {code}")
        if not capacity < count.value <= _SURFACE_DISPLAY_MAX_PARAMS:
            break
        capacity = count.value
    raise SurfaceDisplayRefused(SURFACE_DISPLAY_BAD_RESPONSE)


def _packed_floats(values):
    return struct.pack(f"<{len(values)}d", *values)


def _face_is_its_surface(face, source):
    """Whether `face` has `source`'s domains and closure and evaluates as `source` at two
    off-diagonal points, so that it is not held transposed."""
    domains = [(face.Domain(d), source.Domain(d)) for d in (0, 1)]
    if any(_packed_floats((a.T0, a.T1)) != _packed_floats((b.T0, b.T1))
           for a, b in domains):
        return False
    if any(face.IsClosed(d) != source.IsClosed(d) for d in (0, 1)):
        return False
    (du, _), (dv, _) = domains
    for fu, fv in ((0.3, 0.7), (0.6, 0.15)):
        u, v = du.T0 + (du.T1 - du.T0) * fu, dv.T0 + (dv.T1 - dv.T0) * fv
        p, q = face.PointAt(u, v), source.PointAt(u, v)
        if _packed(((p.X, p.Y, p.Z),)) != _packed(((q.X, q.Y, q.Z),)):
            return False
    return True


def surface_display_params(surface, direction, tolerance):
    """The display grid lines of a NurbsSurface, PlaneSurface, RevSurface or Extrusion, or of a
    BrepFace that evaluates as its underlying surface, along `direction`, placed in Rust.
    Raises SurfaceDisplayRefused, by name, for a surface Rust cannot place; there is no
    fallback route."""
    global _native_surface_display_calls
    fn = _surface_display_binding()
    face = isinstance(surface, r3.BrepFace)
    # rhino3dm hands a face's surface back as a plain Surface; its record still names its
    # class: the export reads NurbsSurface, PlaneSurface, RevSurface and Extrusion records.
    source = surface.UnderlyingSurface() if face else surface
    if not isinstance(source, (r3.Surface, r3.Extrusion)):
        raise SurfaceDisplayRefused(SURFACE_DISPLAY_UNREAD)
    if face and not _face_is_its_surface(surface, source):
        raise SurfaceDisplayRefused(SURFACE_DISPLAY_TRANSPOSED)
    # A line on every knot only where the object exposes KnotsU / KnotsV.
    got = _surface_display_call(fn, source, direction, tolerance,
                                isinstance(surface, r3.NurbsSurface))
    _native_surface_display_calls += 1
    return got


# DXF curve approximation (narwhal_pure_core_dxf_approx_points, native/pure_core/src/dxf_approx.rs):
# `export_commands._approx_points` for a NurbsCurve, ArcCurve or LineCurve read from its Encode()
# record. This is the only route: the Python twin is retired, and its answers on rhino3dm 8.35.0
# Linux x86_64 are frozen as Rust fixtures (native/pure_core/tests/dxf_approx_frozen.rs). The
# library is required; a curve Rust cannot approximate is refused by name.
_DXF_APPROX_NOT_RECOGNISED, _DXF_APPROX_NOT_FINITE, _DXF_APPROX_ROOM = 1, 2, 4
DXF_APPROX_UNREAD = ("not written: DXF approximation reads a 3-D NURBS curve, arc or line "
                     "that evaluates, and this curve is not one")
DXF_APPROX_NOT_FINITE = ("not written: DXF approximation refused a curve whose points or "
                         "chords are not finite")
_dxf_approx_fn = None
_native_dxf_approx_calls = 0


class DxfApproxRefused(ValueError):
    """A curve the DXF approximation refuses; the message names why."""


def _dxf_approx_binding():
    global _dxf_approx_fn
    fn = _dxf_approx_fn
    if fn is not None:
        return fn
    with _lock:
        if _dxf_approx_fn is None:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_dxf_approx_points
            except (AttributeError, OSError) as exc:
                raise NativeNearestError(
                    f"required DXF approximation export missing: {path}: {exc}") from exc
            fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_double,
                           ctypes.c_double, ctypes.c_double, _D, ctypes.c_size_t,
                           ctypes.POINTER(ctypes.c_size_t)]
            fn.restype = ctypes.c_int32
            _dxf_approx_fn = fn
        return _dxf_approx_fn


def dxf_approx_points(curve, tol, t0, t1):
    """`export_commands._approx_points` in Rust: the points ``(x, y, z)`` along `curve` from
    `t0` to `t1` whose chords stay within `tol`. Raises DxfApproxRefused for a curve Rust
    refuses, by name."""
    global _native_dxf_approx_calls
    fn = _dxf_approx_binding()
    record = base64.b64decode(curve.Encode()["data"])
    capacity = 4096
    for _attempt in range(2):
        out = array.array("d", bytes(24 * capacity))
        count = ctypes.c_size_t(0)
        code = fn(record, len(record), float(tol), float(t0), float(t1),
                  (ctypes.c_double * len(out)).from_buffer(out), capacity, ctypes.byref(count))
        if code == 0:
            _native_dxf_approx_calls += 1
            it = iter(out[:3 * count.value])
            return list(zip(it, it, it))
        if code == _DXF_APPROX_NOT_RECOGNISED:
            raise DxfApproxRefused(DXF_APPROX_UNREAD)
        if code == _DXF_APPROX_NOT_FINITE:
            raise DxfApproxRefused(DXF_APPROX_NOT_FINITE)
        if code != _DXF_APPROX_ROOM or count.value <= capacity:
            raise NativeNearestError(f"DXF approximation protocol status {code}")
        capacity = count.value
    raise NativeNearestError("DXF approximation room protocol")


_PLANAR_AREA_NO_REGION = 3
_PLANAR_AREA_NOT_RECOGNISED = 1
_PLANAR_AREA_ERR_INPUT = -2
_planar_area_cache = None
_native_planar_area_calls = 0


def _planar_area_bindings():
    """Required pure-core bindings for planar area/centroid and measurement arithmetic."""
    global _planar_area_cache
    key = os.environ.get(_ENV) or "<packaged>"
    if _planar_area_cache is not None and _planar_area_cache[0] == key:
        return _planar_area_cache[1]
    path = (Path(key).expanduser() if key != "<packaged>" else
            Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _planar_area_cache is not None and _planar_area_cache[0] == key:
            return _planar_area_cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativeNearestError("required planar area ABI version mismatch")
            area_fn = lib.narwhal_pure_core_planar_area_centroid
            area_fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p,
                                ctypes.c_size_t, _D]
            area_fn.restype = ctypes.c_int32
            plane_fn = lib.narwhal_pure_core_curve_plane_v1
            plane_fn.argtypes = [_D, ctypes.c_size_t, _D]
            plane_fn.restype = ctypes.c_int32
            combine_fn = lib.narwhal_pure_core_combine_centroids_v1
            combine_fn.argtypes = [_D, ctypes.c_size_t, _D]
            combine_fn.restype = ctypes.c_int32
            angle_fn = lib.narwhal_pure_core_angle_between_v1
            angle_fn.argtypes = [_D, _D, _D]
            angle_fn.restype = ctypes.c_int32
        except (OSError, AttributeError) as exc:
            raise NativeNearestError(
                f"required planar area library missing or stale: {path}: {exc}") from exc
        _planar_area_cache = key, (area_fn, plane_fn, combine_fn, angle_fn)
        return _planar_area_cache[1]


def _planar_area_call(fn, shape, record):
    out = (ctypes.c_double * 8)()
    code = fn(shape, len(shape), record, len(record), out)
    if code == _PLANAR_AREA_NO_REGION:
        return None
    if code == _PLANAR_AREA_NOT_RECOGNISED:
        return _PLANAR_AREA_NOT_RECOGNISED
    if code != 0:
        raise NativeNearestError(f"native planar area protocol status {code}")
    return out[0], out[1], (out[2], out[3], out[4]), (out[5], out[6], out[7])


def planar_area_centroid(curve):
    """Required Rust planar curve area and centroid; missing library raises NativeNearestError."""
    global _native_planar_area_calls
    fn = _planar_area_bindings()[0]
    if not isinstance(curve, r3.Curve) or not curve.IsClosed:
        return None
    if isinstance(curve, r3.NurbsCurve):
        shape, record = b"", base64.b64decode(curve.Encode()["data"])
    elif isinstance(curve, (r3.PolyCurve, r3.PolylineCurve)):
        shape = base64.b64decode(curve.Encode()["data"])
        record = base64.b64decode(curve.ToNurbsCurve().Encode()["data"])
    else:
        shape, record = b"", base64.b64decode(curve.ToNurbsCurve().Encode()["data"])
    got = _planar_area_call(fn, shape, record)
    if got == _PLANAR_AREA_NOT_RECOGNISED and shape:
        got = _planar_area_call(fn, b"", record)
    if got == _PLANAR_AREA_NOT_RECOGNISED:
        raise NativeNearestError("native planar area did not recognise curve record")
    _native_planar_area_calls += 1
    return got


def _flat_points(points):
    flat = array.array("d")
    count = 0
    for p in points:
        coords = tuple(p)
        if len(coords) != 3:
            raise NearestInputError(f"expected 3-D point, got {len(coords)} coordinates")
        flat.extend((float(coords[0]), float(coords[1]), float(coords[2])))
        count += 1
    buf = (ctypes.c_double * len(flat)).from_buffer(flat) if flat else None
    return buf, count, flat


def curve_plane(points):
    """Required Rust Newell plane fit for sampled 3-D points."""
    fn = _planar_area_bindings()[1]
    buf, count, _keep = _flat_points(points)
    out = (ctypes.c_double * 6)()
    code = fn(buf, count, out)
    if code == _PLANAR_AREA_NO_REGION:
        return None
    if code == _PLANAR_AREA_ERR_INPUT:
        raise NearestInputError("curve_plane received non-finite coordinates")
    if code != 0:
        raise NativeNearestError(f"native curve_plane protocol status {code}")
    return (out[0], out[1], out[2]), (out[3], out[4], out[5])


def combine_centroids(parts):
    """Required Rust cumulative centroid with first-order error propagation."""
    fn = _planar_area_bindings()[2]
    flat = array.array("d")
    count = 0
    for p in parts:
        row = tuple(p)
        if len(row) != 4:
            raise NearestInputError(f"expected 4-tuple centroid part, got {len(row)}")
        c, ce = tuple(row[2]), tuple(row[3])
        if len(c) != 3 or len(ce) != 3:
            raise NearestInputError("centroid part coordinates and errors must be 3-D")
        flat.extend((float(row[0]), float(row[1]), float(c[0]), float(c[1]), float(c[2]),
                     float(ce[0]), float(ce[1]), float(ce[2])))
        count += 1
    buf = (ctypes.c_double * len(flat)).from_buffer(flat) if flat else None
    out = (ctypes.c_double * 8)()
    code = fn(buf, count, out)
    if code == _PLANAR_AREA_NO_REGION:
        return None
    if code == _PLANAR_AREA_ERR_INPUT:
        raise NearestInputError("combine_centroids received non-finite input")
    if code != 0:
        raise NativeNearestError(f"native combine_centroids protocol status {code}")
    return out[0], out[1], (out[2], out[3], out[4]), (out[5], out[6], out[7])


def angle_between(u, v):
    """Required Rust angle in degrees [0, 180] between two 3-D direction vectors."""
    fn = _planar_area_bindings()[3]
    tu, tv = tuple(u), tuple(v)
    if len(tu) != 3 or len(tv) != 3:
        raise NearestInputError("angle_between requires 3-D direction vectors")
    cu = (ctypes.c_double * 3)(float(tu[0]), float(tu[1]), float(tu[2]))
    cv = (ctypes.c_double * 3)(float(tv[0]), float(tv[1]), float(tv[2]))
    out = ctypes.c_double()
    code = fn(cu, cv, ctypes.byref(out))
    if code == _PLANAR_AREA_NO_REGION:
        raise ValueError("a zero-length line has no direction")
    if code == _PLANAR_AREA_ERR_INPUT:
        raise NearestInputError("angle_between received non-finite vector")
    if code != 0:
        raise NativeNearestError(f"native angle_between protocol status {code}")
    return float(out.value)


_surface_mass_cache = None
_native_surface_mass_calls = 0


def _surface_mass_bindings():
    """Required pure-core bindings for NURBS surface area/volume quadrature."""
    global _surface_mass_cache
    key = os.environ.get(_ENV) or "<packaged>"
    if _surface_mass_cache is not None and _surface_mass_cache[0] == key:
        return _surface_mass_cache[1]
    path = (Path(key).expanduser() if key != "<packaged>" else
            Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _surface_mass_cache is not None and _surface_mass_cache[0] == key:
            return _surface_mass_cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativeNearestError("required surface mass ABI version mismatch")
            rec_fn = lib.narwhal_pure_core_nurbs_surface_mass_record_v1
            rec_fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_ubyte, _D]
            rec_fn.restype = ctypes.c_int32
            raw_fn = lib.narwhal_pure_core_nurbs_surface_mass_v1
            raw_fn.argtypes = [ctypes.c_size_t, ctypes.c_size_t, _D, ctypes.c_size_t,
                               _D, ctypes.c_size_t, _D, ctypes.c_size_t, ctypes.c_size_t,
                               ctypes.c_ubyte, ctypes.c_ubyte, _D]
            raw_fn.restype = ctypes.c_int32
            total_fn = lib.narwhal_pure_core_surface_mass_total_v1
            total_fn.argtypes = [_D, ctypes.c_size_t, ctypes.c_ubyte, _D]
            total_fn.restype = ctypes.c_int32
        except (OSError, AttributeError) as exc:
            raise NativeNearestError(
                f"required surface mass library missing or stale: {path}: {exc}") from exc
        _surface_mass_cache = key, (rec_fn, raw_fn, total_fn)
        return _surface_mass_cache[1]


def nurbs_surface_mass(surface, orientation_reversed=False):
    """Required Rust Gauss-Legendre quadrature for an untrimmed NurbsSurface."""
    global _native_surface_mass_calls
    rec_fn, raw_fn, _total_fn = _surface_mass_bindings()
    rev = 1 if orientation_reversed else 0
    out = (ctypes.c_double * 16)()
    record = base64.b64decode(surface.Encode()["data"])
    code = rec_fn(record, len(record), rev, out)
    if code == _PLANAR_AREA_NOT_RECOGNISED:
        ku = array.array("d", surface.KnotsU)
        kv = array.array("d", surface.KnotsV)
        pts = surface.Points
        cu, cv = int(pts.CountU), int(pts.CountV)
        rat = 1 if surface.IsRational else 0
        cvs = array.array("d")
        for i in range(cu):
            for j in range(cv):
                p = pts[i, j]
                cvs.extend((p.X, p.Y, p.Z, p.W) if rat else (p.X, p.Y, p.Z))
        ku_buf = (ctypes.c_double * len(ku)).from_buffer(ku)
        kv_buf = (ctypes.c_double * len(kv)).from_buffer(kv)
        cv_buf = (ctypes.c_double * len(cvs)).from_buffer(cvs)
        code = raw_fn(int(surface.OrderU), int(surface.OrderV), ku_buf, len(ku),
                      kv_buf, len(kv), cv_buf, cu, cv, rat, rev, out)
    if code == _PLANAR_AREA_ERR_INPUT:
        raise NearestInputError("invalid or degenerate NURBS surface for quadrature")
    if code != 0:
        raise NativeNearestError(f"native surface mass protocol status {code}")
    _native_surface_mass_calls += 1
    return tuple(out)


def surface_mass_total(faces, solid):
    """``(mass, mass_err, centroid, centroid_err)`` of all the :func:`nurbs_surface_mass`
    rows of one shape: its area, or with `solid` its volume. The centroid is None when the
    mass is not positive."""
    fn = _surface_mass_bindings()[2]
    rows = array.array("d", (value for face in faces for value in face))
    out = (ctypes.c_double * 8)()
    code = fn((ctypes.c_double * len(rows)).from_buffer(rows) if rows else None,
              len(rows) // 16, 1 if solid else 0, out)
    if code == _PLANAR_AREA_NO_REGION:
        return out[0], out[1], None, None
    if code == _PLANAR_AREA_ERR_INPUT:
        raise NearestInputError("surface mass total received non-finite input")
    if code != 0:
        raise NativeNearestError(f"native surface mass total protocol status {code}")
    return out[0], out[1], tuple(out[2:5]), tuple(out[5:8])
