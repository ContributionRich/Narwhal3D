"""Closest point on a curve (pure: rhino3dm only, no bpy).

Why this module exists
----------------------
In rhino3dm 8.35.0, **`Curve.ClosestPoint` does
not exist.** Five separate things need it -- the **Near** object snap, `Project`,
`Pull`, `Extend` and `Divide` -- so it is built once, here, and returns the curve
**PARAMETER** as well as the point, because every one of those callers needs the
parameter and not just the location.

What it solves
--------------
Minimise ``f(t) = |C(t) - P|^2`` over the curve's domain. Its derivative is
``2 (C(t) - P) . C'(t)``, so an interior minimum is a root of::

    g(t) = (C(t) - P) . C'(t) = 0

Newton on ``g`` needs ``g'(t) = |C'(t)|^2 + (C(t) - P) . C''(t)``, and
``DerivativeAt(t, 2)`` supplies ``C``, ``C'`` and ``C''`` in one call. It returns a
**list of Point3d of length count+1**, with element 0 holding the position; its values
agree with a central finite-difference cross-check.

**The function is multi-modal and that is designed for, not discovered.** A point
inside a circle is equidistant from a whole family of points; a wiggly NURBS has
one local minimum per wiggle. A single Newton seed therefore finds *a* minimum,
not *the* minimum. So the search:

1. samples every SPAN -- the span breaks come from the knot vector where one is
   available, so the samples straddle every knot; a uniform sample of the whole domain
   can walk straight past a knot discontinuity;
2. keeps every sample that is a **local** minimum of the sampled distance (the
   ends count as local minima when they beat their one neighbour, which is what
   covers a query at a closed curve's SEAM -- see `_local_minimum_seeds`, where
   the mutation test that settled this is recorded);
3. runs Newton from each of those, clamped to the domain;
4. takes the global best over {Newton results} u {all samples} u {both domain
   endpoints}. Including the raw samples means the answer can never be *worse*
   than the coarse sample, and including the endpoints is what makes a query off
   the end of an open curve return the END parameter instead of an extrapolation
   -- Newton alone cannot produce a boundary answer.

The analytic short-cut, and what it is really for
------------------------------------------------
For a line, an arc or a circle the nearest point is closed form. **MEASURED, and
it is not in the capability table:** `Curve.ClosestPoint` is absent but
`Circle.ClosestPoint` / `Circle.ClosestParameter` and `Arc.ClosestPoint` /
`Arc.ClosestParameter` **do exist** in 8.35.0, and `Arc.ClosestPoint` **clamps to
the arc's angle span** rather than wrapping to the underlying circle: querying
(0,-8,0) against the 0..1 rad arc of a radius-5 circle returns the
start point, angle 0). So the exact point comes from McNeel's own primitive.

What that buys is not a few extra digits -- it is that the problem stops being
multi-modal. Searching for a target that is known to lie **on** the curve has a
single minimum of value zero, so the parameter solve cannot land on the wrong
branch. The analytic route therefore feeds the SAME searcher with the exact
nearest point as its target.

**And it is verified at run time, not assumed.** After the parameter solve the
module checks that ``|C(t) - Q| <= tolerance``; if the analytic point is not
actually on the curve the shortcut is abandoned and the general search runs on
the original point. `.method` says which route produced the answer, so a caller
(or a test) can tell.

The trap this avoids
--------------------
It is tempting to write "IsLinear -> t = T0 + s (T1 - T0)". **MEASURED: that is
wrong.** A degree-3 curve whose control points are collinear but unevenly spaced
-- ``(0,0,0) (1,0,0) (2,0,0) (10,0,0)`` -- reports ``IsLinear() == True`` and its
parameterisation deviates from the affine one by **2.67 units**. `IsLinear` says the
curve's *shape* is a line; it says
nothing about its *parameterisation*. So even the linear route solves for the
parameter rather than interpolating it.

Numerical parameters
--------------------
The tolerance is the document's absolute tolerance from `units.py`, never a fixed
literal. The sampling density, Newton iteration cap, and parameter epsilon are internal
numerical choices because the reference CAD application does not expose corresponding values.
"""
from __future__ import annotations

import math

import rhino3dm as r3

try:                                  # normal import, inside the addon package
    from . import units
except ImportError:                   # supports direct file-path loading
    import units


#: Number of sub-samples per span used to seed the search. Six is enough to
#: separate the local minima of a single polynomial span (a span of degree d has
#: at most d-1 interior extrema of distance, and the curves we build are degree
#: <= 3), while keeping the cost low enough for an interactive osnap. There is no
#: the reference CAD application-documented value to measure here.
SAMPLES_PER_SPAN = 6

#: Newton iteration cap. Newton on a well-seeded root converges
#: quadratically, so this is a safety net against a pathological curve, not a
#: working budget; 60 is far beyond what convergence needs.
MAX_NEWTON = 60

#: Relative parameter epsilon. Used to decide "this parameter IS the
#: domain endpoint" and to stop Newton; scaled by the domain span so it means the
#: same thing whether the domain is [0,1] or [0,6.28].
PARAM_EPS = 1e-12


def default_tolerance():
    """The document's absolute tolerance, in model units.

    the reference CAD application's default is 0.01 mm. Read through `units.py` rather than using a literal so a
    document whose tolerance differs is honoured automatically.
    """
    # Use the document's tolerance in model units, not a fixed 0.01 default.
    return units.document_tolerance()


class ClosestPoint:
    """The answer: a parameter first, then everything derived from it.

    * ``t``        -- the curve parameter of the nearest point.
    * ``point``    -- ``curve.PointAt(t)`` as an ``(x, y, z)`` tuple. It IS
      ``PointAt(t)`` and not some separately-computed location, so a caller can
      rely on the two agreeing exactly.
    * ``distance`` -- ``|point - P|``.
    * ``method``   -- ``"line"``, ``"arc"``, ``"circle"`` or ``"nurbs"``: which
      route found it. Only ``"nurbs"`` relied on the multi-seed search alone.
    * ``at_end``   -- True when the answer is a domain endpoint of an OPEN curve,
      i.e. the true perpendicular foot lies off the curve. Callers that need a
      genuine perpendicular (`Extend`, some `Project` cases) must check this;
      the perpendicularity condition does NOT hold at an end.
    * ``ambiguous``-- True when the query point is on a circle's or arc's axis,
      where every point of the curve is equidistant and no nearest point exists.
      The returned parameter is then the domain start, chosen arbitrarily and
      flagged rather than presented as an answer.
    """

    __slots__ = ("t", "point", "distance", "method", "at_end", "ambiguous")

    def __init__(self, t, point, distance, method, at_end=False,
                 ambiguous=False):
        self.t = float(t)
        self.point = tuple(float(c) for c in point)
        self.distance = float(distance)
        self.method = method
        self.at_end = bool(at_end)
        self.ambiguous = bool(ambiguous)

    def __repr__(self):  # pragma: no cover - debugging aid
        flags = "".join((" at_end" if self.at_end else "",
                         " AMBIGUOUS" if self.ambiguous else ""))
        return (f"ClosestPoint(t={self.t!r}, point={self.point!r}, "
                f"distance={self.distance!r}, method={self.method}{flags})")


# ---------------------------------------------------------------------------
# the public entry point
# ---------------------------------------------------------------------------

def closest_point_on_curve(curve, point, tolerance=None):
    """The point of `curve` nearest the 3-D `point`, as a :class:`ClosestPoint`.

    `tolerance` defaults to the document's absolute tolerance
    (:func:`default_tolerance`) and is used for the run-time check on the
    analytic shortcut and for axis-ambiguity detection -- not as the convergence
    target, which is machine precision.

    Raises ValueError when `curve` has no usable domain.
    """
    return _closest(curve, point, tolerance, _PACK_ON_DEMAND)


#: `packed` sentinel: pack the curve for the native search when a query first needs it.
_PACK_ON_DEMAND = object()


class PreparedCurve:
    """A curve prepared for many closest-point queries, e.g. the samples of one fit.

    The object works on a private copy of the curve and packs it for the native search
    once, so each query costs no control-point read. Its answers equal
    :func:`closest_point_on_curve` on the curve as it was when prepared; later edits to
    `curve` cannot change them. The object belongs to one operation and is not cached.
    """

    __slots__ = ("_curve", "_packed")

    def __init__(self, curve):
        self._curve = curve.Duplicate()
        self._packed = _native_pack(self._curve)

    def closest(self, point, tolerance=None):
        """The closest point, as :func:`closest_point_on_curve` gives it."""
        return _closest(self._curve, point, tolerance, self._packed)

    def closest_many(self, points, tolerance=None):
        """Prepared queries through qualified native batch or native scalar calls.

        Analytic SDK routes retain their method/ambiguity semantics. Infrastructure
        and input refusals are explicit; neither path replays Python search math.
        """
        bounded = []
        for point in points:
            if len(bounded) >= 100000:
                raise _native_module().NearestInputError("nearest batch target limit 100000")
            bounded.append(point)
        points = bounded
        rows = None
        if self._packed is not None and _is_general_nurbs(self._curve):
            rows = _native_module().search_many(self._packed, [_pt(q) for q in points])
        if rows is None:
            return [self.closest(q, tolerance) for q in points]
        if len(rows) != len(points) or any(r is None for r in rows):
            raise _native_module().NativeNearestError("nearest batch returned incomplete results")
        return [ClosestPoint(r[0], r[1], r[2], "nurbs", r[3], False) for r in rows]


def _is_general_nurbs(curve):
    """True when `_analytic_target` is None for every query: no circle, arc or line."""
    return (_try(curve, "TryGetCircle") is None and _try(curve, "TryGetArc") is None
            and not _is_linear(curve))


def _closest(curve, point, tolerance, packed):
    """The search behind :func:`closest_point_on_curve`.

    `packed` is `_PACK_ON_DEMAND`, the curve's native packing, or None when there is none.
    """
    tol = default_tolerance() if tolerance is None else float(tolerance)
    p = _pt(point)
    t0, t1 = _domain(curve)
    if not (t1 > t0):
        raise ValueError(f"curve has a degenerate domain [{t0}, {t1}]")

    exact = _analytic_target(curve, p, tol)
    if exact is not None:
        method, target, ambiguous = exact
        if ambiguous:
            q = _eval(curve, t0)
            return ClosestPoint(t0, q, _curve_distance(q, p), method, False, True)
        if packed is _PACK_ON_DEMAND:
            packed = _native_pack(curve)
        res = _search_target(curve, target, tol, method, packed)
        # Run-time verification: the analytic point must really be ON the curve.
        # If it is not (a curve that reports IsLinear but doubles back past its
        # own chord, say) the shortcut is abandoned rather than trusted.
        if _curve_distance(res.point, target) <= tol:
            return ClosestPoint(res.t, res.point, _curve_distance(res.point, p), method,
                                res.at_end, False)

    if packed is _PACK_ON_DEMAND:
        packed = _native_pack(curve)
    t, q, dist, at_end = _native_search(packed, p)
    return ClosestPoint(t, q, dist, "nurbs", at_end, False)


def _search_target(curve, target, tol, method, packed):
    """Verify an analytic SDK target through required original-curve search."""
    t, q, dist, at_end = _native_search(packed, target)
    return ClosestPoint(t, q, dist, method, at_end, False)


def _curve_distance(a, b):
    # SDK analytic targets still use the legacy distance recipe. Translate only
    # its numeric refusal, not exceptions raised by SDK evaluation callbacks.
    try:
        value = _dist(a, b)
    except OverflowError as error:
        raise _native_module().NearestInputError("nearest distance overflow") from error
    if not math.isfinite(value):
        raise _native_module().NearestInputError("nearest distance must be finite")
    return value


def _native_pack(curve):
    """Snapshot NURBS data or retain the original SDK object for native callbacks."""
    return _native_module().pack(curve)


def _native_search(packed, p):
    """Required native answer; a missing/protocol failure is never replayed."""
    result = _native_module().search(packed, p)
    if result is None:
        raise _native_module().NativeNearestError("nearest native returned no answer")
    return result


def _native_module():
    try:                                  # normal import, inside the addon package
        from . import native_nearest
    except ImportError:                   # supports direct file-path loading
        import native_nearest
    return native_nearest


def distance_to_curve(curve, point, tolerance=None):
    """Shortest distance from `point` to `curve`.

    A thin wrapper so callers that only want the distance do not have to reach
    into the result. `bridge.distance_to_curve` still does this by dense
    sampling; this one solves it.
    """
    return closest_point_on_curve(curve, point, tolerance).distance


class NearCache:
    """What :func:`near_point` reuses for one curve: its analytic kind and its packed
    NURBS data. Built once per snap target; the target is rebuilt on every edit."""

    __slots__ = ("analytic", "packed")

    def __init__(self, curve):
        circle = _try(curve, "TryGetCircle")
        arc = None if circle is not None else _try(curve, "TryGetArc")
        if circle is not None:
            self.analytic = ("circle", circle)
        elif arc is not None:
            self.analytic = ("arc", arc)
        elif _is_linear(curve):
            self.analytic = ("line", None)
        else:
            self.analytic = None
        try:
            from . import native_nearest
        except ImportError:                   # loaded directly, without a package
            import native_nearest
        # NURBS snapshot or original SDK callback object, never a converted curve.
        self.packed = native_nearest.pack(curve)


def near_point(curve, point, cache, tolerance=None):
    """Near snap through required native search on original curve data/SDK calls.

    Analytic targets, ambiguity and verification retain their SDK behavior.
    Missing/stale native libraries or invalid protocol never trigger Python math.
    """
    if cache.packed is None:
        raise _native_module().NativeNearestError("Near cache has no original curve packing")
    try:
        from . import native_nearest
    except ImportError:                       # loaded directly, without a package
        import native_nearest
    tol = default_tolerance() if tolerance is None else float(tolerance)
    p = _pt(point)
    if cache.analytic is not None:
        kind, primitive = cache.analytic
        if kind == "circle":
            exact = _circle_target(primitive, p, tol)
        elif kind == "arc":
            exact = _arc_target(primitive, p, tol)
        else:
            exact = _line_target(curve, p)
        if exact is not None:
            _method, target, ambiguous = exact
            if ambiguous:
                return _eval(curve, _domain(curve)[0])
            res = native_nearest.search(cache.packed, target)
            if _dist(res[1], target) <= tol:
                return res[1]
    res = native_nearest.search(cache.packed, p)
    return res[1]


# ---------------------------------------------------------------------------
# the analytic routes: they supply an exact TARGET, not an answer
# ---------------------------------------------------------------------------

def _analytic_target(curve, p, tol):
    """``(method, exact_nearest_point, ambiguous)`` or None for a general NURBS.

    Order matters: a full circle must be recognised before the arc test, because
    MEASURED, ``TryGetArc()`` also succeeds on a full circle (returning an Arc
    with ``IsCircle``), and the circle route is the one with the right ambiguity
    story.
    """
    circle = _try(curve, "TryGetCircle")
    if circle is not None:
        return _circle_target(circle, p, tol)

    arc = _try(curve, "TryGetArc")
    if arc is not None:
        return _arc_target(arc, p, tol)

    if _is_linear(curve):
        return _line_target(curve, p)

    return None


def _circle_target(circle, p, tol):
    """Closed form on a full circle, via McNeel's own `Circle.ClosestPoint`.

    A point on the circle's AXIS is equidistant from every point of the circle,
    so there is no nearest point. That is detected from the in-plane radial
    component and reported (`ambiguous`) instead of returning whatever the
    primitive happens to pick. The threshold is the document tolerance: within
    it of the axis the answer is arbitrary anyway.
    """
    if _radial_length(circle.Plane, circle.Center, p) <= tol:
        return ("circle", None, True)
    q = circle.ClosestPoint(_p3(p))
    return ("circle", _pt(q), False)


def _arc_target(arc, p, tol):
    """Closed form on an arc, via `Arc.ClosestPoint`.

    MEASURED: `Arc.ClosestPoint` CLAMPS to the arc's own angle span -- a query
    beyond the arc's end returns the arc's endpoint, it does not wrap round the
    underlying circle. That is exactly the semantics wanted here, so the
    clamping is handled by McNeel's primitive rather than local code.
    """
    if _radial_length(arc.Plane, arc.Center, p) <= tol:
        return ("arc", None, True)
    q = arc.ClosestPoint(_p3(p))
    if q is None:
        return None
    return ("arc", _pt(q), False)


def _line_target(curve, p):
    """Closed-form projection onto the CHORD, clamped to its ends.

    The clamp is what makes a query off the end of the curve resolve to the end
    point rather than to an extrapolation.

    Note what this deliberately does NOT do: it does not turn the projection
    fraction into a parameter. MEASURED -- a degree-3 curve with collinear but
    unevenly spaced control points reports ``IsLinear() == True`` while its
    parameterisation is 2.67 units away from affine, so interpolating the
    parameter would be badly wrong. The exact POINT is used as a search target
    and the parameter is solved for.
    """
    t0, t1 = _domain(curve)
    a = _eval(curve, t0)
    b = _eval(curve, t1)
    d = _sub(b, a)
    dd = _dot(d, d)
    if dd <= 0.0:
        return None                       # zero-length chord: nothing to project
    s = _dot(_sub(p, a), d) / dd
    s = 0.0 if s < 0.0 else (1.0 if s > 1.0 else s)
    return ("line", (a[0] + d[0] * s, a[1] + d[1] * s, a[2] + d[2] * s), False)


def _radial_length(plane, center, p):
    """How far `p` is from the axis through `center` along `plane`'s normal.

    Measured in the plane, as ``hypot`` of the two in-plane components, so it is
    zero exactly on the axis.
    """
    c = _pt(center)
    d = _sub(p, c)
    xa = _pt(plane.XAxis)
    ya = _pt(plane.YAxis)
    return math.hypot(_dot(d, xa), _dot(d, ya))


# ---------------------------------------------------------------------------
# the searcher: one implementation, used by every route
# ---------------------------------------------------------------------------

def _search(curve, target, tol, method):
    """Compatibility entry point: native search on the original curve, no replay."""
    t, q, distance, at_end = _native_search(_native_pack(curve), target)
    return ClosestPoint(t, q, distance, method, at_end, False)


# ---------------------------------------------------------------------------
# small helpers
# ---------------------------------------------------------------------------

def _pt(p):
    """An (x, y, z) tuple from a Point3d/Vector3d or any 3-sequence."""
    if hasattr(p, "X"):
        return (p.X, p.Y, p.Z)
    return (float(p[0]), float(p[1]), float(p[2]))


def _p3(p):
    return r3.Point3d(float(p[0]), float(p[1]), float(p[2]))


def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _dist(a, b):
    return math.sqrt((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2
                     + (a[2] - b[2]) ** 2)


def _eval(curve, t):
    return _pt(curve.PointAt(t))


def _domain(curve):
    d = curve.Domain
    return float(d.T0), float(d.T1)


def _knots(curve):
    try:
        knots = curve.Knots
    except Exception:  # noqa: BLE001
        return None
    if knots is None:
        return None
    try:
        return [float(k) for k in knots]
    except Exception:  # noqa: BLE001
        return None


def _is_closed(curve):
    try:
        return bool(curve.IsClosed)
    except Exception:  # noqa: BLE001
        return False


def _is_linear(curve):
    try:
        return bool(curve.IsLinear())
    except Exception:  # noqa: BLE001
        return False


def _try(curve, name):
    """Call an optional `TryGet*` and return its result, or None."""
    fn = getattr(curve, name, None)
    if fn is None:
        return None
    try:
        return fn()
    except Exception:  # noqa: BLE001
        return None


# ===========================================================================
# Closest point on a surface (the surface twin of closest_point_on_curve)
#
# `Surface.ClosestPoint` and `Brep.ClosestPoint` are both ABSENT in rhino3dm
# (measured). This is the primitive `Pull` sits on -- Pull is closest-point
# projection onto a surface, whereas Project is directional.
#
# Minimise |S(u,v) - P|^2: at the minimum S - P is orthogonal to BOTH partials.
# Gauss-Newton in (u, v) needs only the first derivatives Su, Sv; rhino3dm has no
# Surface.DerivativeAt (measured), so those are central finite differences. The
# multi-modality is worse than for a curve, so seed generously from a grid over
# the knot spans in each direction and keep the global best.
# ===========================================================================

class ClosestSurfacePoint:
    """The nearest point on a surface: its (u, v), the point, and the distance.

    * ``u``, ``v``  -- the surface parameters of the nearest point.
    * ``point``     -- ``surface.PointAt(u, v)`` as a tuple; it IS that, so the
      parameters and the location cannot drift apart.
    * ``distance``  -- ``|point - P|``.
    * ``on_edge``   -- True when the answer sits on a domain BOUNDARY of an open
      direction, i.e. the true foot of the perpendicular lies off the surface.
      The orthogonality condition does NOT hold there, exactly as `at_end` warns
      for a curve.
    * ``ambiguous`` -- True when the foot is NOT unique: the query point is
      equidistant from a whole ring or iso-curve of surface points, e.g. a point on
      a cylinder's axis or a sphere's centre. Mirrors the curve `ClosestPoint`'s
      `ambiguous`: the returned (u, v) is then one arbitrary member of that set,
      flagged rather than presented as THE answer. A point ON the surface is never
      ambiguous. Keeping this detector on the closest-point primitive gives curve and
      surface results consistent semantics.
    """

    __slots__ = ("u", "v", "point", "distance", "on_edge", "ambiguous")

    def __init__(self, u, v, point, distance, on_edge=False, ambiguous=False):
        self.u = float(u)
        self.v = float(v)
        self.point = tuple(float(c) for c in point)
        self.distance = float(distance)
        self.on_edge = bool(on_edge)
        self.ambiguous = bool(ambiguous)

    def __repr__(self):  # pragma: no cover - debugging aid
        flags = "".join((" on_edge" if self.on_edge else "",
                         " AMBIGUOUS" if self.ambiguous else ""))
        return (f"ClosestSurfacePoint(u={self.u!r}, v={self.v!r}, "
                f"point={self.point!r}, distance={self.distance!r}{flags})")


def _native_surface_module():
    try:                                  # normal import, inside the addon package
        from . import native_surface_nearest
    except ImportError:                   # supports direct file-path loading
        import native_surface_nearest
    return native_surface_nearest


def closest_point_on_surface(surface, point, tolerance=None):
    """The point of `surface` nearest the 3-D `point`, as a ClosestSurfacePoint.

    `tolerance` defaults to the document's absolute tolerance, the same
    convention as `closest_point_on_curve`. Runs the required native Rust
    surface solver (`narwhal_pure_core_nearest_on_nurbs_surface_v1` for
    `ON_NurbsSurface` records, or `narwhal_pure_core_nearest_on_surface_callbacks_v1`
    for general SDK surfaces); never replays a Python solver.
    """
    tol = default_tolerance() if tolerance is None else float(tolerance)
    u, v, pt, dist, on_edge, ambiguous = _native_surface_module().search_surface(
        surface, _pt(point), tol
    )
    return ClosestSurfacePoint(u, v, pt, dist, on_edge, ambiguous)
