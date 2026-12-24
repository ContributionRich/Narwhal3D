"""Closest point on a curve or surface: the host side (pure: rhino3dm only, no bpy).

`Curve.ClosestPoint` does not exist in rhino3dm 8.35.0, and the Near snap, `Project`,
`Pull`, `Extend` and `Divide` need it, with the curve PARAMETER as well as the point.

Rust decides everything here. This module reads the curve through its SDK and passes the
data on; without the pure core every query raises `NativeNearestError`.

* `nearest.rs` searches the original curve: it samples every span, refines each local
  minimum with Newton and keeps the global best, both ends included.
* `nearest_primitive.rs` gives the exact nearest point of a line, arc or circle. That point
  is only a search TARGET: `IsLinear` describes a curve's shape, not its parameterisation
  (a collinear cubic with uneven control points is 2.67 units from affine), so the
  parameter is always solved for. If the search does not reach the target, the curve is
  not that primitive and the original point is searched for. `.method` names the route.

The tolerance is the document's absolute tolerance from `units.py`, never a literal.
"""
from __future__ import annotations

try:                                  # normal import, inside the addon package
    from . import units
except ImportError:                   # supports direct file-path loading
    import units


def default_tolerance():
    """The document's absolute tolerance, in model units.

    Read through `units.py`, so a document whose tolerance differs is honoured.
    """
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
    return _closest(curve, point, tolerance, _primitive(curve))


class PreparedCurve:
    """A curve prepared for many closest-point queries, e.g. the samples of one fit.

    The object works on a private copy of the curve and packs it for the native search
    once, so each query costs no control-point read. Its answers equal
    :func:`closest_point_on_curve` on the curve as it was when prepared; later edits to
    `curve` cannot change them. The object belongs to one operation and is not cached.
    """

    __slots__ = ("_curve", "_packed", "_primitive")

    def __init__(self, curve):
        self._curve = curve.Duplicate()
        self._packed = _native_pack(self._curve)
        self._primitive = _primitive(self._curve)

    def closest(self, point, tolerance=None):
        """The closest point, as :func:`closest_point_on_curve` gives it."""
        return _closest(self._curve, point, tolerance, self._primitive, self._packed)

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
        if self._primitive is None:
            rows = _native_module().search_many(self._packed, [_pt(q) for q in points])
        if rows is None:
            return [self.closest(q, tolerance) for q in points]
        if len(rows) != len(points) or any(r is None for r in rows):
            raise _native_module().NativeNearestError("nearest batch returned incomplete results")
        return [ClosestPoint(r[0], r[1], r[2], "nurbs", r[3], False) for r in rows]


def _primitive(curve):
    """``(method, data)`` of a curve the SDK recognises as a circle, arc or line, or None.

    The circle comes first: ``TryGetArc()`` also succeeds on a full circle.
    """
    circle = _try(curve, "TryGetCircle")
    if circle is not None:
        return "circle", _round(circle)
    arc = _try(curve, "TryGetArc")
    if arc is not None:
        return "arc", _round(arc) + (arc.StartAngle, arc.EndAngle)
    if _try(curve, "IsLinear"):
        t0, t1 = _domain(curve)
        return "line", _eval(curve, t0) + _eval(curve, t1)
    return None


def _round(shape):
    plane = shape.Plane
    return (*_pt(shape.Center), *_pt(plane.XAxis), *_pt(plane.YAxis), shape.Radius)


def _closest(curve, point, tolerance, primitive, packed=None):
    """The search behind :func:`closest_point_on_curve`.

    `primitive` is `_primitive(curve)`; `packed` is the curve's native packing, or None to
    pack it when the search needs it.
    """
    tol = default_tolerance() if tolerance is None else float(tolerance)
    p = _pt(point)
    t0, t1 = _domain(curve)
    if not (t1 > t0):
        raise ValueError(f"curve has a degenerate domain [{t0}, {t1}]")
    native = _native_module()

    if primitive is not None:
        method, data = primitive
        target, ambiguous = native.primitive_target(data, p, tol)
        if ambiguous:
            q = _eval(curve, t0)
            return ClosestPoint(t0, q, native.accept(q, q, p, tol)[1], method, False, True)
        if target is not None:
            packed = _native_pack(curve) if packed is None else packed
            t, q, _, at_end = _native_search(packed, target)
            reached, dist = native.accept(q, target, p, tol)
            if reached:
                return ClosestPoint(t, q, dist, method, at_end, False)

    packed = _native_pack(curve) if packed is None else packed
    t, q, dist, at_end = _native_search(packed, p)
    return ClosestPoint(t, q, dist, "nurbs", at_end, False)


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
    """What :func:`near_point` reuses for one curve: its primitive and its packed data.
    Built once per snap target; the target is rebuilt on every edit."""

    __slots__ = ("primitive", "packed")

    def __init__(self, curve):
        self.primitive = _primitive(curve)
        self.packed = _native_pack(curve)


def near_point(curve, point, cache, tolerance=None):
    """The Near snap's point: :func:`closest_point_on_curve` with a `NearCache`."""
    return _closest(curve, point, tolerance, cache.primitive, cache.packed).point


# ---------------------------------------------------------------------------
# small helpers
# ---------------------------------------------------------------------------

def _pt(p):
    """An (x, y, z) tuple from a Point3d/Vector3d or any 3-sequence."""
    if hasattr(p, "X"):
        return (p.X, p.Y, p.Z)
    return (float(p[0]), float(p[1]), float(p[2]))


def _eval(curve, t):
    return _pt(curve.PointAt(t))


def _domain(curve):
    d = curve.Domain
    return float(d.T0), float(d.T1)


def _try(curve, name):
    """Call an optional SDK query and return its result, or None."""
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
