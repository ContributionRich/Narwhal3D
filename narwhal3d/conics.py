"""Exact rational-quadratic conic construction for drawing commands."""
from __future__ import annotations

import math

import rhino3dm as r3


def _sub(a, b):
    return tuple(a[i] - b[i] for i in range(3))


def _dot(a, b):
    return sum(a[i] * b[i] for i in range(3))


def _barycentric(point, a, b, c):
    v0, v1, v2 = _sub(b, a), _sub(c, a), _sub(point, a)
    d00, d01, d11 = _dot(v0, v0), _dot(v0, v1), _dot(v1, v1)
    d20, d21 = _dot(v2, v0), _dot(v2, v1)
    denominator = d00 * d11 - d01 * d01
    scale = max(d00 * d11, 1.0)
    if abs(denominator) <= 1e-14 * scale:
        raise ValueError("start, apex and end do not define a conic plane")
    lb = (d11 * d20 - d01 * d21) / denominator
    lc = (d00 * d21 - d01 * d20) / denominator
    la = 1.0 - lb - lc
    reconstructed = tuple(la * a[i] + lb * b[i] + lc * c[i] for i in range(3))
    if math.dist(reconstructed, point) > 1e-8 * max(1.0, math.dist(a, b), math.dist(a, c)):
        raise ValueError("the through point is not in the conic plane")
    return la, lb, lc


def rho_from_point(start, end, apex, point):
    """Return the rational conic rho whose segment passes through *point*."""
    l0, l1, l2 = _barycentric(point, start, apex, end)
    if min(l0, l1, l2) <= 0.0:
        raise ValueError("the through point must lie inside the conic control triangle")
    root0, root2 = math.sqrt(l0), math.sqrt(l2)
    t = root2 / (root0 + root2)
    base = 2.0 * t * (1.0 - t)
    denominator = l0 / ((1.0 - t) ** 2)
    weight = l1 * denominator / base
    rho = weight / (1.0 + weight)
    if not 0.0 < rho < 1.0:
        raise ValueError("the through point does not define 0 < rho < 1")
    return rho


def _unit(value):
    length = math.sqrt(_dot(value, value))
    if length <= 1e-12:
        raise ValueError("direction must be non-zero")
    return tuple(component / length for component in value)


def _quadratic(p0, p1, p2):
    curve = r3.NurbsCurve(3, False, 3, 3)
    for index, point in enumerate((p0, p1, p2)):
        curve.Points[index] = r3.Point4d(point[0], point[1], point[2], 1.0)
    curve.Knots[0] = curve.Knots[1] = 0.0
    curve.Knots[2] = curve.Knots[3] = 1.0
    if not curve.IsValid:
        raise ValueError("quadratic conic construction failed")
    return curve


def parabola_from_vertex(vertex, focus, end, half=False):
    """Exact finite parabola segment from vertex/focus and one end."""
    axis = _unit(_sub(focus, vertex))
    a = math.dist(vertex, focus)
    delta = _sub(end, vertex)
    axial = _dot(delta, axis)
    side_vector = _sub(delta, tuple(axial * component for component in axis))
    side = _unit(side_vector)
    transverse = _dot(delta, side)
    if axial <= 0.0 or abs(transverse) <= 1e-12:
        raise ValueError("end must lie off the axis and beyond the vertex")
    expected = transverse * transverse / (4.0 * a)
    if abs(axial - expected) > 1e-7 * max(1.0, axial, expected):
        # The picked end sets the finite extent; project it to the exact parabola
        # with the supplied vertex/focus rather than fitting a different conic.
        axial = expected
        end = tuple(vertex[i] + axial * axis[i] + transverse * side[i]
                    for i in range(3))
    u = transverse / (2.0 * a)
    if half:
        control = tuple(vertex[i] + a * u * side[i] for i in range(3))
        return _quadratic(vertex, control, end), vertex, focus
    other = tuple(vertex[i] + axial * axis[i] - transverse * side[i] for i in range(3))
    middle = tuple(vertex[i] - axial * axis[i] for i in range(3))
    return _quadratic(other, middle, end), vertex, focus


def parabola_from_three(start, end, vertex):
    """Exact symmetric parabola through two endpoints with a picked vertex."""
    midpoint = tuple((start[i] + end[i]) * 0.5 for i in range(3))
    axis_vector = _sub(midpoint, vertex)
    axis = _unit(axis_vector)
    axial = _dot(axis_vector, axis)
    half_chord = _sub(end, midpoint)
    transverse = math.sqrt(_dot(half_chord, half_chord))
    if transverse <= 1e-12 or axial <= 1e-12:
        raise ValueError("endpoints and vertex must define a non-degenerate symmetric parabola")
    if abs(_dot(half_chord, axis)) > 1e-8 * max(1.0, transverse):
        raise ValueError("vertex must lie on the perpendicular bisector of the endpoints")
    a = transverse * transverse / (4.0 * axial)
    focus = tuple(vertex[i] + a * axis[i] for i in range(3))
    curve, _vertex, _focus = parabola_from_vertex(vertex, focus, end, half=False)
    if curve.PointAtStart.DistanceTo(r3.Point3d(*start)) > 1e-8:
        curve.Reverse()
    return curve, focus


def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def parabola_through_direction(start, through, end, direction):
    """Parabola3Pt's default construction -- MEASURED (research_preview_14 R5 Parabola3Pt,
    exact control points of five direction picks plus one blind prediction): the parabola
    from `start` to `end` passing through `through`, whose AXIS is parallel to the line from
    `end` to `direction`. Exact: one non-rational quadratic Bezier (3 control points), as the
    reference program's result is.

    With M the chord midpoint and u the unit axis, the middle control point is C = M - (s/2) u,
    so B(t) = start + t (end - start) - s t (1 - t) u; `through` fixes t and s exactly.
    Returns ``(curve, focus)``."""
    p0, p1, p2 = (tuple(float(c) for c in p) for p in (start, through, end))
    d = _sub(p2, p0)
    w = _sub(p1, p0)
    normal = _cross(d, w)
    nn = _dot(normal, normal)
    if nn <= 1e-24 * max(1.0, _dot(d, d) * _dot(w, w)):
        raise ValueError("the three points are in a line")
    u = _sub(tuple(float(c) for c in direction), p2)
    u = _sub(u, tuple(_dot(u, normal) / nn * c for c in normal))
    u = _unit(u)
    e1 = _unit(d)
    e2 = _unit(_cross(normal, d))
    a11, a12 = _dot(d, e1), -_dot(u, e1)
    a21, a22 = _dot(d, e2), -_dot(u, e2)
    r1, r2 = _dot(w, e1), _dot(w, e2)
    det = a11 * a22 - a12 * a21
    if abs(det) <= 1e-12 * math.sqrt(_dot(d, d)):
        raise ValueError("the direction runs along the chord, so no parabola fits")
    t = (r1 * a22 - a12 * r2) / det
    k = (a11 * r2 - a21 * r1) / det
    if not 0.0 < t < 1.0 or abs(k) <= 1e-12:
        raise ValueError("no parabola with that direction passes through the point")
    s = k / (t * (1.0 - t))
    m = tuple((p0[i] + p2[i]) / 2.0 for i in range(3))
    c = tuple(m[i] - 0.5 * s * u[i] for i in range(3))
    curve = _quadratic(p0, c, p2)
    a = tuple(p0[i] - 2.0 * c[i] + p2[i] for i in range(3))
    aa = _dot(a, a)
    tv = -_dot(_sub(c, p0), a) / aa
    vertex = tuple((1 - tv) ** 2 * p0[i] + 2 * tv * (1 - tv) * c[i] + tv * tv * p2[i]
                   for i in range(3))
    half_velocity = tuple(c[i] - p0[i] + tv * a[i] for i in range(3))   # B'(tv) / 2
    speed2 = 4.0 * _dot(half_velocity, half_velocity)
    focal = speed2 / (4.0 * math.sqrt(aa))      # 1 / (2 curvature), curvature 2|a| / |B'|^2
    ua = _unit(a)
    focus = tuple(vertex[i] + focal * ua[i] for i in range(3))
    return curve, focus


def parabola_from_focus(focus, direction, end, half=False):
    """Exact parabola where focus + direction establish the opening axis."""
    axis = _unit(_sub(direction, focus))
    delta = _sub(end, focus)
    x = _dot(delta, axis)
    transverse_vector = _sub(delta, tuple(x * component for component in axis))
    y = math.sqrt(_dot(transverse_vector, transverse_vector))
    if y <= 1e-12:
        raise ValueError("end must lie off the parabola axis")
    a = (-x + math.sqrt(x * x + y * y)) / 2.0
    if a <= 1e-12:
        raise ValueError("focus, direction and end do not define a parabola")
    vertex = tuple(focus[i] - a * axis[i] for i in range(3))
    projected_end = tuple(vertex[i] + (y * y / (4.0 * a)) * axis[i]
                          + transverse_vector[i] for i in range(3))
    return parabola_from_vertex(vertex, focus, projected_end, half=half)


class HyperbolaEndOnAxis(ValueError):
    """The end lies ON the center-focus axis. MEASURED (Research13 #71): the reference CAD application returns to
    Command: silently there, so the command distinguishes this refusal."""


def hyperbola_from_center(center, focus, end):
    """Exact rational-quadratic hyperbola branch, symmetric about the transverse axis.

    MEASURED (Research13 #71): the reference CAD application's default Hyperbola (center, focus, end) is ONE
    degree-2 rational curve with 3 control points that runs from the end mirrored
    across the axis, through the vertex, to the picked end (center (0,0,0), focus
    (5,0,0), end (6, 4*sqrt(3)) gave start (6,-6.928), end (6,6.928)).

    For x^2/a^2 - y^2/b^2 = 1 with ends (x, -y) and (x, y), the end tangents meet the
    axis at x' = a^2 / x, and the middle weight w = x / a puts C(1/2) exactly at the
    vertex (a, 0) -- w > 1, so the rational quadratic is a true hyperbola, not a
    sampled approximation.
    """
    axis = _unit(_sub(focus, center))
    c = math.dist(center, focus)
    delta = _sub(end, center)
    x = _dot(delta, axis)
    side_vector = _sub(delta, tuple(x * component for component in axis))
    y = math.sqrt(_dot(side_vector, side_vector))
    if y <= 1e-12:
        raise HyperbolaEndOnAxis("end must lie off the center-focus axis")
    if x <= 0.0:
        raise ValueError("end must lie off the center-focus axis on the focus branch")
    total = x * x + y * y + c * c
    discriminant = total * total - 4.0 * x * x * c * c
    if discriminant <= 0.0:
        raise ValueError("center, focus and end do not define a finite hyperbola")
    a2 = (total - math.sqrt(discriminant)) / 2.0
    b2 = c * c - a2
    if a2 <= 0.0 or b2 <= 0.0:
        raise ValueError("hyperbola coefficients are not positive")
    a, b = math.sqrt(a2), math.sqrt(b2)
    if x <= a * (1.0 + 1e-12):
        raise ValueError("hyperbola end lies at the vertex; no finite branch")
    mirrored = tuple(end[i] - 2.0 * side_vector[i] for i in range(3))
    apex = tuple(center[i] + (a2 / x) * axis[i] for i in range(3))
    weight = x / a
    curve = r3.NurbsCurve(3, True, 3, 3)
    curve.Points[0] = r3.Point4d(mirrored[0], mirrored[1], mirrored[2], 1.0)
    curve.Points[1] = r3.Point4d(apex[0] * weight, apex[1] * weight,
                                apex[2] * weight, weight)
    curve.Points[2] = r3.Point4d(end[0], end[1], end[2], 1.0)
    curve.Knots[0] = curve.Knots[1] = 0.0
    curve.Knots[2] = curve.Knots[3] = 1.0
    if not curve.IsValid:
        raise ValueError("hyperbola construction produced an invalid NURBS")
    return curve, a, b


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
    rho = float(rho)
    if not math.isfinite(rho) or not 0.0 < rho < 1.0:
        raise ValueError("rho must be greater than 0 and less than 1")
    if math.dist(start, end) <= 1e-12:
        raise ValueError("start and end must be different")
    weight = rho / (1.0 - rho)
    return make_rational_quadratic(start, apex, end, (1.0, weight, 1.0))
