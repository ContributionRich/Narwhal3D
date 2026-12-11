"""Optional Rust curve/curve subdivision for NURBS and polyline curves (`intersect._subdivide`).

Rust repeats `_subdivide` and `_dedupe`, with `Curve.Split`, `GetBoundingBox`,
`PointAt` and `Intersection.LineLine` ported from the openNURBS rhino3dm 8.35.0 pins,
so every hit is bit-identical to the Python's. The hits are intersection parameters
and points on existing curves; this never changes document geometry.

The route is live only on a platform in `QUALIFIED_PLATFORMS` (measured: Linux/glibc).
It reaches libm only through `sqrt` and `fma`, but another platform joins only once
scripts/check_pure_core.py has qualified its artifact against the pinned witness hits.

A pair with a `PolylineCurve` (what Polyline and Rectangle make), a `LineCurve` (what Line
makes) or a `PolyCurve` of those (what Join makes) goes to
``narwhal_pure_core_curve_curve_record_hits``, which reads each curve from its ``Encode()``
record (rhino3dm does not expose a polyline's parameters) and also ports those classes'
Evaluate, bounding box and Split. Those round each product on its
own, so that route needs a platform in `POLYLINE_QUALIFIED_PLATFORMS`. Its hits on the
pinned witness pairs are frozen, bit for bit, in
native/pure_core/tests/curvex_record_witnesses.rs; the record port, not the loaded SDK,
is the authority on a qualified platform.
"""
from __future__ import annotations

import array
import base64
import ctypes
import math
import operator
import os
from pathlib import Path
import platform
import sys
import threading

import rhino3dm as r3

_ENV = "NARWHAL_PURE_CORE"
_ERR_SIZE = -3
_FIRST_CAPACITY = 64
_MAX_DEPTH = 64          # the export's recursion bound; a deeper request stays in Python
# Platforms whose qualified library carries the export. A platform joins only after
# scripts/check_pure_core.py qualifies its artifact; elsewhere the Python recursion answers.
QUALIFIED_PLATFORMS = frozenset({"linux"})
_lock = threading.Lock()
_signature = None
_binding = None
_native_calls = 0
# Pairs with a polyline (see the module docstring) need a platform here.
POLYLINE_QUALIFIED_PLATFORMS = frozenset({("linux", "x86_64")})
_record_state = None    # (signature, binding or None, capability text)
# Classes only the record export reads (rhino3dm hides a polyline's parameters, and a
# LineCurve or PolyCurve is no NurbsCurve): a pair with one of them goes there.
_RECORD_CLASSES = (r3.PolylineCurve, r3.LineCurve, r3.PolyCurve)
_native_record_calls = 0


def _nurbs_data():
    try:
        from . import nurbs_data
    except ImportError:          # loaded standalone (tests / probes)
        import nurbs_data
    return nurbs_data

_D = ctypes.POINTER(ctypes.c_double)


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _hits_binding():
    global _signature, _binding
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if _signature == signature:
        return _binding
    with _lock:
        if _signature == signature:
            return _binding
        _signature, _binding = signature, None
        packaged = Path(__file__).resolve().parent / "native" / _library_name()
        candidates = (Path(explicit).expanduser(),) if explicit else (packaged,)
        if sys.platform not in QUALIFIED_PLATFORMS:
            candidates = ()
        for path in candidates:
            if not path.is_file():
                continue
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_curve_curve_hits
            except (AttributeError, OSError):
                continue
            curve = [ctypes.c_size_t, _D, ctypes.c_size_t, _D, ctypes.c_size_t, ctypes.c_ubyte]
            fn.argtypes = curve + curve + [ctypes.c_double, ctypes.c_size_t, _D,
                                           ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
            fn.restype = ctypes.c_int32
            _binding = fn
            return fn
        return None


def available():
    return _hits_binding() is not None


def capability():
    """``"qualified"`` when the export is live, otherwise the reason it is not."""
    if sys.platform not in QUALIFIED_PLATFORMS:
        return f"not qualified on {sys.platform}; curve_curve recurses in Python"
    if _hits_binding() is None:
        return "curve/curve export unavailable; curve_curve recurses in Python"
    return "qualified"


def _pack(curve):
    """``(args, keep)`` for one curve, or None when it is not a valid `NurbsCurve`.

    `Split` refuses an invalid curve, which the port does not reproduce, so such a
    curve stays in Python.
    """
    if not isinstance(curve, r3.NurbsCurve) or not curve.IsValid:
        return None
    order, rational, knots, cvs = _nurbs_data().arrays(curve)   # homogeneous CVs
    count = len(cvs) // 4
    if order < 2 or count < order or len(knots) != order + count - 2:
        return None
    args = (order, (ctypes.c_double * len(knots)).from_buffer(knots), len(knots),
            (ctypes.c_double * len(cvs)).from_buffer(cvs), count,
            int(rational))
    return args, (knots, cvs)


def point_hits(a, b, tol, max_depth):
    """``[(point, t_a, t_b)]`` of `_dedupe(_subdivide(a, b, ...))`, or None.

    None (a curve that is not a valid `NurbsCurve` or `PolylineCurve`, no library, an
    unqualified polyline route, or a case the port does not cover) keeps the Python
    recursion. So does a `tol` that is not a finite number or a `max_depth` that is not
    an integer from 0 to 64: everything the export is given is checked here first.
    """
    global _native_calls, _native_record_calls
    try:
        depth = operator.index(max_depth)
        tol = float(tol)
    except (TypeError, ValueError, OverflowError):
        return None
    if not (0 <= depth <= _MAX_DEPTH and math.isfinite(tol)):
        return None
    if isinstance(a, _RECORD_CLASSES) or isinstance(b, _RECORD_CLASSES):
        fn = _record_binding()
        if fn is None:
            return None
        try:
            got = _record_call(fn, a, b, tol, depth)
        except Exception:  # noqa: BLE001 -- the Python recursion remains the fallback
            return None
        if got is not None:
            _native_record_calls += 1
        return got
    fn = _hits_binding()
    if fn is None:
        return None
    try:
        pa, pb = _pack(a), _pack(b)
        if pa is None or pb is None:
            return None
        count = ctypes.c_size_t()
        capacity = _FIRST_CAPACITY
        for _attempt in range(2):
            out = array.array("d", bytes(40 * capacity))
            code = fn(*pa[0], *pb[0], tol, depth,
                      (ctypes.c_double * len(out)).from_buffer(out), capacity,
                      ctypes.byref(count))
            if code != _ERR_SIZE:
                break
            capacity = count.value
    except Exception:  # noqa: BLE001 -- the Python recursion remains the fallback
        return None
    if code != 0:
        return None
    _native_calls += 1
    n = count.value
    return [((out[5 * i], out[5 * i + 1], out[5 * i + 2]), out[5 * i + 3], out[5 * i + 4])
            for i in range(n)]


def _intersect():
    try:
        from . import intersect
    except ImportError:          # loaded standalone (tests / probes)
        import intersect
    return intersect


def _here():
    return sys.platform, platform.machine()


def _encoded(curve):
    """The record of a valid `NurbsCurve`, `PolylineCurve`, `LineCurve` or `PolyCurve`, as
    bytes, or None."""
    if not isinstance(curve, (r3.NurbsCurve, *_RECORD_CLASSES)) or not curve.IsValid:
        return None
    return base64.b64decode(curve.Encode()["data"])


def _record_call(fn, a, b, tol, depth):
    """The records export's hits for `a` and `b`, or None when it does not answer."""
    ra, rb = _encoded(a), _encoded(b)
    if ra is None or rb is None:
        return None
    count = ctypes.c_size_t()
    capacity = _FIRST_CAPACITY
    for _attempt in range(2):
        out = array.array("d", bytes(40 * capacity))
        code = fn(ra, len(ra), rb, len(rb), tol, depth,
                  (ctypes.c_double * len(out)).from_buffer(out), capacity,
                  ctypes.byref(count))
        if code != _ERR_SIZE:
            break
        capacity = count.value
    if code != 0:
        return None
    return [((out[5 * i], out[5 * i + 1], out[5 * i + 2]), out[5 * i + 3], out[5 * i + 4])
            for i in range(count.value)]


def _record_binding():
    global _record_state
    signature = (os.environ.get(_ENV) or "<packaged>", _here(), id(r3))
    state = _record_state
    if state is not None and state[0] == signature:
        return state[1]
    with _lock:
        state = _record_state
        if state is not None and state[0] == signature:
            return state[1]
        fn, text = None, "curve/curve record export unavailable; polylines recurse in Python"
        if signature[1] not in POLYLINE_QUALIFIED_PLATFORMS:
            text = "not qualified on {}/{}; polylines recurse in Python".format(*signature[1])
        else:
            explicit = os.environ.get(_ENV)
            path = (Path(explicit).expanduser() if explicit else
                    Path(__file__).resolve().parent / "native" / _library_name())
            try:
                fn = ctypes.CDLL(str(path)).narwhal_pure_core_curve_curve_record_hits
                fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p,
                               ctypes.c_size_t, ctypes.c_double, ctypes.c_size_t, _D,
                               ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
                fn.restype = ctypes.c_int32
            except (AttributeError, OSError):
                fn = None
            if fn is not None:
                text = "qualified"
        _record_state = signature, fn, text
        return fn


def polyline_capability():
    """``"qualified"`` when pairs with a polyline recurse in Rust, otherwise the reason."""
    _record_binding()
    return _record_state[2]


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
