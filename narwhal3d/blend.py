"""`BlendCrv` -- a blend curve between two curve ends with chosen continuity.

rhino3dm only (no bpy). MEASURED (commands/blendcrv.htm): "creates a blend curve between
curves and / or surface edges with control over the continuity with the input curves";
continuity per end `Position`, `Tangency`, `Curvature`, `G3`, `G4`; `Flip 1 / 2`
"Reverses the direction of the specified curve"; `BlendStart=CurveEnd` "Starts the blend at
the end of the curve where the curve was selected".

THE CONSTRUCTION -- one Bezier, the lowest degree that carries the continuity. Matching k
derivatives at one end and m at the other fixes k + m + 2 control points, so the degree is
k + m + 1: Position (k=0) both ends -> 1 (a line), Tangency (1) -> 3, Curvature (2) -> 5,
G3 -> 7, and G4 -> 9.

THE SOLVE -- all blend orientation, chord-length speed scaling, and endpoint-derivative
control-point solving are NATIVE at every supported order: `blend_curves`,
`blend_curves_at`, and `blend_curve_to_point` all route through Rust
`native_blend_crv.solve_blend` (`narwhal_pure_core_blend_crv_solve`), while
`blend_bezier_points` wraps `native_blend` (`narwhal_pure_core_blend_bezier_points`) for
all 25 `(k0, k1)` pairs up to G4. The retired pure-Python endpoint solver and the
break-even dispatch threshold are retired (see the native ownership document): a
missing / stale / refused library, or a library that rejects validated inputs, raises an
explicit native error (`NativeBlendCrvError` / `NativeBlendError`) -- never a silent
Python replay. What stays Python is the host glue -- the openNURBS `DerivativeAt`
extraction and the `NurbsCurve` construction.

The blend B(t), t in [0, 1], takes the input curve's derivatives SCALED by a reparameter-
isation with constant speed factor lambda: B^(j)(0) = lambda^j C^(j). A reparameterisation
with phi'' = phi''' = ... = 0 leaves the tangent direction, the curvature vector and its
higher analogues unchanged, so equal scaled derivatives give G1 / G2 / G3 / G4 exactly --
and C^j continuity of the reparameterised curve, which is stronger. Each end's derivatives
are oriented so the parameter runs OUT of curve 1 into the blend and on INTO curve 2, as a
continuation does.

This implementation chooses lambda so |B'| at each end equals the chord between the two
ends. the reference CAD application's handle lengths are interactive and adjusted in its preview; that interaction
is not implemented here.
"""
from __future__ import annotations

import math

import rhino3dm as r3

CONTINUITIES = ("Position", "Tangency", "Curvature", "G3", "G4")
ORDER = {name: i for i, name in enumerate(CONTINUITIES)}     # derivatives matched


def _xyz(v):
    return (v.X, v.Y, v.Z)


def _mul(a, s):
    return tuple(x * s for x in a)


def _norm(a):
    return math.sqrt(sum(x * x for x in a))


def blend_bezier_points(p0_derivs, p1_derivs, k0, k1, lam0, lam1):
    """The Bezier control points matching `k0` scaled derivatives at t=0 and `k1` at t=1.

    `p0_derivs` = [P0, D1, ...] (oriented OUT of curve 1), `p1_derivs` = [P1, D1, ...]
    (oriented INTO curve 2). Degree n = k0 + k1 + 1. Solved from the Bezier end-derivative
    identities B^(j)(0) = n!/(n-j)! * Delta^j P_0 (forward differences), and the mirror
    image at t = 1.

    The solve runs NATIVE for every supported order (all 25 (k0, k1) pairs, each end
    0..4 / G4): `native_blend.blend_bezier_points` is the exact Rust implementation of
    that algebra, bit-for-bit the retired pure-Python loop. There is no Python
    endpoint solver left to fall back to: a missing / stale / refused library, or a
    library that rejects validated inputs, raises `native_blend.NativeBlendError`
    (explicit, by name) -- it is never silently replayed through Python.
    """
    try:
        from . import native_blend
    except ImportError:               # direct file-path loading, without a package
        import native_blend

    # the flatten below slices with k+1, so a non-int order must be refused HERE, by
    # name, instead of dying with a bare TypeError -- the native layer is the single
    # validation authority for the solve.
    for k in (k0, k1):
        if not isinstance(k, int) or isinstance(k, bool):
            raise native_blend.NativeBlendError(
                f"unsupported blend order k={k!r}; only integer orders 0..4 (G0..G4) are supported")
    flat0 = [v for d in p0_derivs[:k0 + 1] for v in d]
    flat1 = [v for d in p1_derivs[:k1 + 1] for v in d]
    return native_blend.blend_bezier_points(flat0, flat1, k0, k1, lam0, lam1)


def bezier_curve(points):
    """A clamped NurbsCurve of degree len(points)-1 (a Bezier), non-rational."""
    n = len(points) - 1
    crv = r3.NurbsCurve(3, False, n + 1, n + 1)
    for i, p in enumerate(points):
        crv.Points[i] = r3.Point4d(p[0], p[1], p[2], 1.0)
    for i in range(2 * n):
        crv.Knots[i] = 0.0 if i < n else 1.0
    return crv


def blend_curves(curve1, end1, curve2, end2, cont1="Curvature", cont2="Curvature",
                 flip1=False, flip2=False):
    """The blend from `curve1` at `end1` ("start"/"end") to `curve2` at `end2`.

    Routes through `blend_curves_at` (backed by Rust `native_blend_crv.solve_blend`).
    Returns ``(blend_curve, info)``; `info` carries the degree and the two scale factors.
    Raises ValueError (by name) for an unknown continuity, a degenerate input end (a zero
    derivative where continuity needs it), or two ends that coincide.
    """
    d1, d2 = curve1.Domain, curve2.Domain
    t1 = d1.T1 if end1 == "end" else d1.T0
    sign1 = 1.0 if end1 == "end" else -1.0
    t2 = d2.T1 if end2 == "end" else d2.T0
    sign2 = -1.0 if end2 == "end" else 1.0
    return blend_curves_at(
        curve1, t1, sign1, curve2, t2, sign2, cont1, cont2, flip1, flip2
    )


def _raw_derivatives_at(curve, t, count):
    """Flat xyz list `[P, D1, ..., D_count]` at parameter `t` from exact openNURBS derivatives."""
    raw = curve.DerivativeAt(t, count) if count else [curve.PointAt(t)]
    return [c for v in raw[:count + 1] for c in _xyz(v)]


def _native_blend_crv():
    try:
        from . import native_blend_crv
    except ImportError:
        import native_blend_crv
    return native_blend_crv


def blend_curves_at(curve1, t1, sign1, curve2, t2, sign2,
                    cont1="Curvature", cont2="Curvature", flip1=False, flip2=False):
    """Blend `curve1` at parameter `t1` (oriented by `sign1`) to `curve2` at `t2` (`sign2`).

    All orientation, chord-length speed scaling, and Bezier control-point solving run in
    Rust (`native_blend_crv.solve_blend`); no Python math fallback.
    """
    for c in (cont1, cont2):
        if c not in ORDER:
            raise ValueError(f"unknown continuity {c!r}; use {', '.join(CONTINUITIES)}")
    k0, k1 = ORDER[cont1], ORDER[cont2]
    raw0 = _raw_derivatives_at(curve1, t1, k0)
    raw1 = _raw_derivatives_at(curve2, t2, k1)
    s0 = -sign1 if flip1 else sign1
    s1 = -sign2 if flip2 else sign2
    pts, lam0, lam1 = _native_blend_crv().solve_blend(raw0, raw1, k0, k1, s0, s1)
    return bezier_curve(pts), {"degree": k0 + k1 + 1, "lambda": (lam0, lam1)}


def blend_curve_to_point(curve1, t1, sign1, target_point, cont1="Curvature", flip1=False):
    """Blend `curve1` at parameter `t1` (oriented by `sign1`) to a 3D `target_point`.

    OURS: matches `cont1` (Position..G4) at `curve1(t1)` and Position (`k1=0`) at
    `target_point`, yielding a single exact clamped Bezier of degree `k0 + 1`.
    """
    if cont1 not in ORDER:
        raise ValueError(f"unknown continuity {cont1!r}; use {', '.join(CONTINUITIES)}")
    k0 = ORDER[cont1]
    raw0 = _raw_derivatives_at(curve1, t1, k0)
    raw1 = [float(target_point[0]), float(target_point[1]), float(target_point[2])]
    s0 = -sign1 if flip1 else sign1
    pts, lam0, lam1 = _native_blend_crv().solve_blend(raw0, raw1, k0, 0, s0, 1.0)
    return bezier_curve(pts), {"degree": k0 + 1, "lambda": (lam0, lam1)}


def nearer_end(curve, point):
    """"start" or "end" -- which end of `curve` is nearer `point` (BlendStart=CurveEnd:
    "Starts the blend at the end of the curve where the curve was selected")."""
    s, e = _xyz(curve.PointAtStart), _xyz(curve.PointAtEnd)
    return "start" if math.dist(s, point) <= math.dist(e, point) else "end"


def curvature_vector(curve, t):
    """The curvature vector at `t` from DERIVATIVES (never samples):
    kappa = (d1 x d2) x d1 / |d1|^4."""
    _p, d1, d2 = (_xyz(v) for v in curve.DerivativeAt(t, 2)[:3])

    def cross(u, v):
        return (u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0])

    s = _norm(d1)
    return _mul(cross(cross(d1, d2), d1), 1.0 / s ** 4)
