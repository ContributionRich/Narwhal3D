"""Rust curve/curve subdivision (the point hits of `intersect.curve_curve`).

Rust runs the recursive bounding-box subdivision, the chord base case, the Newton
refinement and the dedupe, with `Curve.Split`, `GetBoundingBox`, `PointAt` and
`Intersection.LineLine` ported from the openNURBS rhino3dm 8.35.0 pins for every class
it reads, so every hit is bit for bit the one the retired Python recursion gave (frozen in
native/pure_core/tests/curvex_arc_frozen.rs, curvex_record_witnesses.rs and
curvex_host_cases.rs). The hits are intersection parameters and points on existing
curves; this never changes document geometry.

Two `NurbsCurve`s go to ``narwhal_pure_core_curve_curve_hits`` as arrays. Any other pair
of an `ArcCurve`, `LineCurve`, `PolylineCurve`, `PolyCurve` (of these, nested) or
`NurbsCurve` goes to ``narwhal_pure_core_curve_curve_record_hits``, which reads each curve
from its ``Encode()`` record (rhino3dm does not expose a polyline's parameters or an arc's
angle interval). A curve Rust does not read (a `BrepEdge`, an invalid NURBS curve or arc,
a record the reader refuses) or arguments it cannot take raise `CurveIntersectRefused`
naming why; nothing is answered in its place. A missing library raises
`NativeIntersectError`.
"""
from __future__ import annotations

import array
import base64
import ctypes
import math
import operator
import os
from pathlib import Path
import sys
import threading

import rhino3dm as r3

_ENV = "NARWHAL_PURE_CORE"
_ERR_SIZE = -3
_FIRST_CAPACITY = 64
_MAX_DEPTH = 64          # the exports' recursion bound
_D = ctypes.POINTER(ctypes.c_double)
_lock = threading.Lock()
_bindings = None         # (signature, arrays export, records export)
_native_calls = 0
_native_record_calls = 0
# The classes the record export reads (an ArcCurve, LineCurve, PolylineCurve or PolyCurve
# is no NurbsCurve, and rhino3dm hides their parameters).
_RECORD_CLASSES = (r3.ArcCurve, r3.PolylineCurve, r3.LineCurve, r3.PolyCurve)


class NativeIntersectError(RuntimeError):
    """The pure-core library or its curve/curve exports cannot be loaded."""


class CurveIntersectRefused(ValueError):
    """Rust does not intersect this pair; the message says why. Nothing answers instead."""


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


def _exports():
    """``(arrays export, records export)``; raises `NativeIntersectError` when unavailable."""
    global _bindings
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    state = _bindings
    if state is not None and state[0] == signature:
        return state[1], state[2]
    with _lock:
        path = (Path(explicit).expanduser() if explicit else
                Path(__file__).resolve().parent / "native" / _library_name())
        try:
            lib = ctypes.CDLL(str(path))
            hits = lib.narwhal_pure_core_curve_curve_hits
            records = lib.narwhal_pure_core_curve_curve_record_hits
        except (AttributeError, OSError) as e:
            raise NativeIntersectError(
                f"the curve/curve exports of {path} cannot be loaded: {e}") from e
        curve = [ctypes.c_size_t, _D, ctypes.c_size_t, _D, ctypes.c_size_t, ctypes.c_ubyte]
        hits.argtypes = curve + curve + [ctypes.c_double, ctypes.c_size_t, _D,
                                         ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        hits.restype = ctypes.c_int32
        records.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p,
                            ctypes.c_size_t, ctypes.c_double, ctypes.c_size_t, _D,
                            ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
        records.restype = ctypes.c_int32
        _bindings = signature, hits, records
        return hits, records


def available():
    try:
        _exports()
    except NativeIntersectError:
        return False
    return True


def _name(curve):
    return type(curve).__name__


def _valid(curve):
    """`IsValid`, except that a PolyCurve passes when every segment does.

    openNURBS's Split assumes a valid NURBS curve or arc, which the Rust port does not
    re-check, so those must be valid. A polycurve can fail `IsValid` for its own layout
    (MEASURED: "segment[0] is closed" in a sample file) while every segment is sound;
    `ON_PolyCurve::Split` does not ask, and the record reader checks the layout it needs.
    """
    if isinstance(curve, r3.PolyCurve):
        return all(_valid(s) for s in curve.Explode())
    return bool(curve.IsValid)


def _pack(curve):
    """The export's arguments for a valid `NurbsCurve` in openNURBS array form, and the
    arrays they point into (kept alive by the caller)."""
    order, rational, knots, cvs = _nurbs_data().arrays(curve)   # homogeneous CVs
    count = len(cvs) // 4
    if order < 2 or count < order or len(knots) != order + count - 2:
        raise CurveIntersectRefused(
            f"curve/curve: the NurbsCurve's arrays are malformed (order {order}, "
            f"{count} control points, {len(knots)} knots)")
    args = (order, (ctypes.c_double * len(knots)).from_buffer(knots), len(knots),
            (ctypes.c_double * len(cvs)).from_buffer(cvs), count, int(rational))
    return args, (knots, cvs)


def _call(fn, args, tol, depth):
    count = ctypes.c_size_t()
    capacity = _FIRST_CAPACITY
    for _attempt in range(2):
        out = array.array("d", bytes(40 * capacity))
        code = fn(*args, tol, depth, (ctypes.c_double * len(out)).from_buffer(out),
                  capacity, ctypes.byref(count))
        if code != _ERR_SIZE:
            break
        capacity = count.value
    return code, out, count.value


def point_hits(a, b, tol, max_depth):
    """``[(point, t_a, t_b)]``: every point crossing of `a` and `b`, from Rust.

    Raises `CurveIntersectRefused` (naming why) for a curve Rust does not read, an
    invalid curve, a `tol` that is not a finite number or a `max_depth` that is not an
    integer from 0 to 64; `NativeIntersectError` when the library is missing.
    """
    global _native_calls, _native_record_calls
    try:
        depth = operator.index(max_depth)
        tol = float(tol)
    except (TypeError, ValueError, OverflowError) as e:
        raise CurveIntersectRefused(
            f"curve/curve: tolerance {tol!r} and depth {max_depth!r} must be a number "
            f"and an integer") from e
    if not (0 <= depth <= _MAX_DEPTH and math.isfinite(tol)):
        raise CurveIntersectRefused(
            f"curve/curve: tolerance {tol!r} must be finite and depth {depth} within "
            f"0..{_MAX_DEPTH}")
    for curve in (a, b):
        if not isinstance(curve, (r3.NurbsCurve, *_RECORD_CLASSES)):
            raise CurveIntersectRefused(
                f"curve/curve: a {_name(curve)} is not a curve class Rust reads "
                f"(NurbsCurve, ArcCurve, LineCurve, PolylineCurve, PolyCurve)")
        if not _valid(curve):
            raise CurveIntersectRefused(f"curve/curve: the {_name(curve)} is not valid")
    hits_fn, records_fn = _exports()
    if isinstance(a, r3.NurbsCurve) and isinstance(b, r3.NurbsCurve):
        pa, pb = _pack(a), _pack(b)
        code, out, n = _call(hits_fn, (*pa[0], *pb[0]), tol, depth)
        route = "arrays"
    else:
        ra = base64.b64decode(a.Encode()["data"])
        rb = base64.b64decode(b.Encode()["data"])
        code, out, n = _call(records_fn, (ra, len(ra), rb, len(rb)), tol, depth)
        route = "records"
    if code != 0:
        raise CurveIntersectRefused(
            f"curve/curve: Rust declined the {_name(a)} x {_name(b)} pair "
            f"({route} export status {code})")
    if route == "arrays":
        _native_calls += 1
    else:
        _native_record_calls += 1
    return [((out[5 * i], out[5 * i + 1], out[5 * i + 2]), out[5 * i + 3], out[5 * i + 4])
            for i in range(n)]


# ---------------------------------------------------------------------------
# Surface x surface pairing and section-edge policy (native/pure_core)
# ---------------------------------------------------------------------------

_SECTION_OK = 0
_SECTION_ERR_SHORT = 1
_SECTION_ERR_POLYLINE = -3
_EDGE_KINDS = {"line": 1, "circle": 2, "arc": 3, "nurbs": 4, "polyline": 5}
_section_policy_state = None


class SurfaceIntersectPolicyError(RuntimeError):
    """Required native surface-intersect policy library is missing or stale."""


def _section_policy_bindings():
    global _section_policy_state
    explicit = os.environ.get(_ENV)
    signature = ("env", explicit) if explicit is not None else ("packaged", None)
    if _section_policy_state is not None and _section_policy_state[0] == signature:
        return _section_policy_state[1]
    if explicit == "":
        raise SurfaceIntersectPolicyError("NARWHAL_PURE_CORE is empty")
    path = (Path(explicit).expanduser() if explicit is not None
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _section_policy_state is not None and _section_policy_state[0] == signature:
            return _section_policy_state[1]
        try:
            lib = ctypes.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], ctypes.c_uint32
            if ver() != 1:
                raise SurfaceIntersectPolicyError(f"pure_core ABI mismatch: {path}")
            plan_fn = lib.narwhal_pure_core_plan_surface_pairs_v1
            plan_fn.argtypes = [
                ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t),
                ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t),
            ]
            plan_fn.restype = ctypes.c_int32
            order_fn = lib.narwhal_pure_core_order_section_edges_v1
            u32p = ctypes.POINTER(ctypes.c_uint32)
            u8p = ctypes.POINTER(ctypes.c_ubyte)
            szp = ctypes.POINTER(ctypes.c_size_t)
            order_fn.argtypes = [
                u32p, u32p, u32p, u8p, _D, _D, _D,
                ctypes.c_size_t, szp, ctypes.c_size_t, szp,
            ]
            order_fn.restype = ctypes.c_int32
        except SurfaceIntersectPolicyError:
            raise
        except (AttributeError, OSError) as exc:
            raise SurfaceIntersectPolicyError(
                f"required surface-intersect policy unavailable ({path}): {exc}") from exc
        pair = (plan_fn, order_fn)
        _section_policy_state = (signature, pair)
        return pair


def plan_surface_pairs(surface_count):
    """Deterministic unordered surface pair schedule from Rust."""
    plan_fn, _ = _section_policy_bindings()
    n = operator.index(surface_count)
    if n < 0:
        raise ValueError("surface_count must be non-negative")
    out_count = ctypes.c_size_t(0)
    code = plan_fn(n, None, 0, ctypes.byref(out_count))
    if code not in (_SECTION_OK, _SECTION_ERR_SHORT):
        raise ValueError(f"surface pair planning refused ({code})")
    needed = out_count.value
    if needed == 0:
        return []
    buf = (ctypes.c_size_t * (2 * needed))()
    code = plan_fn(n, buf, needed, ctypes.byref(out_count))
    if code != _SECTION_OK or out_count.value != needed:
        raise ValueError(f"surface pair planning failed ({code})")
    return [(int(buf[2 * k]), int(buf[2 * k + 1])) for k in range(needed)]


def _recipe_descriptor(rec):
    ctype = rec.get("ctype", "nurbs")
    kind = _EDGE_KINDS.get(ctype, 0)
    if ctype == "line":
        a = [float(v) for v in rec["a"]]
        b = [float(v) for v in rec["b"]]
        m = [0.5 * (a[i] + b[i]) for i in range(3)]
        return kind, 1, 2, 0, a, b, m
    if ctype in ("arc", "circle"):
        c = [float(v) for v in rec["center"]]
        n = [float(v) for v in rec["normal"]]
        r = float(rec["radius"])
        x = [float(v) for v in rec["xaxis"]] if rec.get("xaxis") else (
            [1.0, 0.0, 0.0] if abs(n[0]) < 0.9 else [0.0, 1.0, 0.0])
        y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]]
        ym = math.sqrt(sum(v * v for v in y)) or 1.0
        y = [v / ym for v in y]
        t0 = float(rec.get("start", 0.0))
        t1 = float(rec.get("end", 2.0 * math.pi))
        closed = 1 if (ctype == "circle" or abs((t1 - t0) - 2.0 * math.pi) < 1e-9) else 0
        at = lambda t: [c[i] + r * (math.cos(t) * x[i] + math.sin(t) * y[i]) for i in range(3)]
        return (2 if closed else 3), 2, (7 if closed else 3), closed, at(t0), at(t1), at(0.5 * (t0 + t1))
    if ctype == "polyline":
        pts = rec.get("points") or []
        p0 = [float(v) for v in pts[0]] if pts else [0.0, 0.0, 0.0]
        p1 = [float(v) for v in pts[-1]] if pts else p0
        pm = [float(v) for v in pts[len(pts) // 2]] if pts else p0
        closed = 1 if len(pts) >= 2 and math.dist(p0, p1) <= 1e-9 else 0
        return 5, 1, len(pts), closed, p0, p1, pm
    poles = rec.get("poles") or []
    deg = int(rec.get("degree", 0))
    p0 = [float(v) for v in poles[0]] if poles else [0.0, 0.0, 0.0]
    p1 = [float(v) for v in poles[-1]] if poles else p0
    pm = [float(v) for v in poles[len(poles) // 2]] if poles else p0
    closed = 1 if (bool(rec.get("periodic")) or (len(poles) >= 2 and math.dist(p0, p1) <= 1e-9)) else 0
    return kind, deg, len(poles), closed, p0, p1, pm


def order_section_edges(recipes):
    """Validate section edge recipes (refusing polylines) and order canonically in Rust."""
    if not recipes:
        return []
    _, order_fn = _section_policy_bindings()
    n = len(recipes)
    kinds = (ctypes.c_uint32 * n)()
    degrees = (ctypes.c_uint32 * n)()
    poles = (ctypes.c_uint32 * n)()
    closed = (ctypes.c_ubyte * n)()
    starts = (ctypes.c_double * (3 * n))()
    ends = (ctypes.c_double * (3 * n))()
    mids = (ctypes.c_double * (3 * n))()
    for i, rec in enumerate(recipes):
        k, d, p, cl, s, e, m = _recipe_descriptor(rec)
        kinds[i], degrees[i], poles[i], closed[i] = k, d, p, cl
        starts[3 * i:3 * i + 3] = s
        ends[3 * i:3 * i + 3] = e
        mids[3 * i:3 * i + 3] = m
    out = (ctypes.c_size_t * n)()
    out_count = ctypes.c_size_t(0)
    code = order_fn(kinds, degrees, poles, closed, starts, ends, mids, n,
                    out, n, ctypes.byref(out_count))
    if code == _SECTION_ERR_POLYLINE:
        raise ValueError("exact surface intersection refused a polyline approximation")
    if code != _SECTION_OK or out_count.value != n:
        raise ValueError(f"section edge ordering refused ({code})")
    return [recipes[int(out[i])] for i in range(n)]
