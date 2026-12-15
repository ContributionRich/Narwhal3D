"""Exact rational-quadratic conic NURBS construction backed by ``narwhal_pure_core``.

All control-point, weight, knot, and analytic metadata math runs in Rust
(``native/pure_core/src/conic_modes.rs`` via ``native_conic_modes``). Python
retains only ``rhino3dm.NurbsCurve`` host object assembly.
"""
from __future__ import annotations

import math

import rhino3dm as r3

try:
    from . import native_conic_modes as _native
except ImportError:
    import native_conic_modes as _native

HyperbolaEndOnAxis = _native.HyperbolaEndOnAxis


def _curve_from_net(homogeneous, knots, is_rational):
    curve = r3.NurbsCurve(3, bool(is_rational), 3, 3)
    for index in range(3):
        base = index * 4
        curve.Points[index] = r3.Point4d(
            homogeneous[base],
            homogeneous[base + 1],
            homogeneous[base + 2],
            homogeneous[base + 3],
        )
    for index in range(4):
        curve.Knots[index] = knots[index]
    if not curve.IsValid:
        raise ValueError("conic construction produced an invalid NURBS curve")
    return curve


def rho_from_point(start, end, apex, point):
    """Return the rational conic rho whose segment passes through *point*."""
    _h, _k, _rat, _v, _f, rho, _a, _b = _native.conic_net(
        _native.CONIC_KIND_RHO_FROM_POINT, start, end, apex, p3=point
    )
    return rho


def parabola_from_vertex(vertex, focus, end, half=False):
    """Exact finite parabola segment from vertex/focus and one end."""
    h, k, rat, out_v, out_f, _rho, _a, _b = _native.conic_net(
        _native.CONIC_KIND_PARABOLA_VERTEX, vertex, focus, end, half=bool(half)
    )
    return _curve_from_net(h, k, rat), out_v, out_f


def parabola_from_three(start, end, vertex):
    """Exact symmetric parabola through two endpoints with a picked vertex."""
    h, k, rat, _v, focus, _rho, _a, _b = _native.conic_net(
        _native.CONIC_KIND_PARABOLA_THREE, start, end, vertex
    )
    return _curve_from_net(h, k, rat), focus


def parabola_through_direction(start, through, end, direction):
    """Exact parabola from start to end through *through* with axis parallel to end->direction."""
    start, through, end, direction = (tuple(p) for p in (start, through, end, direction))
    h, k, rat, _v, focus, _rho, _a, _b = _native.conic_net(
        _native.CONIC_KIND_PARABOLA_THROUGH_DIR, start, through, end, p3=direction
    )
    return _curve_from_net(h, k, rat), focus


def parabola_from_focus(focus, direction, end, half=False):
    """Exact parabola where focus + direction establish the opening axis."""
    h, k, rat, vertex, out_f, _rho, _a, _b = _native.conic_net(
        _native.CONIC_KIND_PARABOLA_FOCUS, focus, direction, end, half=bool(half)
    )
    return _curve_from_net(h, k, rat), vertex, out_f


def hyperbola_from_mode(mode, p_a, p_b, p_end, *, coeff_a=0.0, coeff_b=0.0):
    """Exact rational-quadratic hyperbola branch via Rust ``narwhal_pure_core``.

    Returns ``(curve, solution_tuple)`` where ``solution_tuple`` is
    ``(center, axis, a, b, c, p0, p1, p2, weight, focus1, focus2)``.
    """
    sol = _native.solve_hyperbola_mode(
        mode, p_a, p_b, p_end, coeff_a=coeff_a, coeff_b=coeff_b
    )
    _center, _axis, _a, _b, _c, p0, p1, p2, weight, _f1, _f2 = sol
    curve = make_rational_quadratic(p0, p1, p2, (1.0, weight, 1.0))
    return curve, sol


def hyperbola_from_center(center, focus, end):
    """Exact rational-quadratic hyperbola branch, symmetric about the transverse axis."""
    h, k, rat, _v, _f, _rho, a, b = _native.conic_net(
        _native.CONIC_KIND_HYPERBOLA_CENTER, center, focus, end
    )
    return _curve_from_net(h, k, rat), a, b


def make_rational_quadratic(p0, p1, p2, weights):
    """Build one exact rational quadratic NURBS from solved control net and weights."""
    curve = r3.NurbsCurve(3, True, 3, 3)
    for index, (point, w) in enumerate(zip((p0, p1, p2), weights)):
        w = float(w)
        if not (math.isfinite(w) and w > 0.0):
            raise ValueError("rational quadratic weights must be finite and positive")
        curve.Points[index] = r3.Point4d(point[0] * w, point[1] * w, point[2] * w, w)
    curve.Knots[0] = curve.Knots[1] = 0.0
    curve.Knots[2] = curve.Knots[3] = 1.0
    if not curve.IsValid:
        raise ValueError("conic construction produced an invalid NURBS curve")
    return curve


def make_conic(start, end, apex, rho):
    """Create one exact rational quadratic conic segment."""
    h, k, rat, _v, _f, _rho, _a, _b = _native.conic_net(
        _native.CONIC_KIND_CONIC, start, end, apex, scalar=rho
    )
    return _curve_from_net(h, k, rat)
