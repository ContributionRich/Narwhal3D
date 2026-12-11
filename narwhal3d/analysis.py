"""Numerical analysis of rhino3dm geometry.

rhino3dm 8.35.0 has no AreaMassProperties / VolumeMassProperties classes, so
these are computed numerically in Rust (`native/pure_core`):

- curve length by Gauss-Legendre quadrature per knot span
- closed planar curve area/centroid by Green's theorem in Rust
- untrimmed NURBS surface area and divergence-theorem volume by Gauss-Legendre
  quadrature per knot span in Rust, with reported error estimates (trimmed faces
  without an exact OCCT master are refused by name)
"""
from __future__ import annotations

import math

try:                                  # normal import, inside the addon package
    from . import arclength
except ImportError:                   # supports loading this module directly, with
    import os as _os                  # no package context and
    import sys as _sys                # no narwhal3d on sys.path)
    _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
    import arclength


# ---------------------------------------------------------------------------
# curves
# ---------------------------------------------------------------------------

def curve_length(curve, n: int = 1024) -> float:
    """Arc length of a curve, exact to tolerance.

    Was a chord-sampled polyline estimate that UNDER-estimated a curved input
    (a radius-5 circle came out 31.415876928 vs the true 31.415926536 -- short by
    4.96e-5). Now delegates to `arclength.length_of` (Gauss-Legendre per knot
    span). `n` is kept for signature compatibility but is unused -- the exact
    integrator needs no sample count. Falls back to the old dense sampling only if
    the exact route raises (a degenerate curve).
    """
    try:
        return arclength.length_of(curve)
    except Exception:  # noqa: BLE001
        d = curve.Domain
        t0, t1 = d.T0, d.T1
        prev = curve.PointAt(t0)
        total = 0.0
        for i in range(1, n + 1):
            p = curve.PointAt(t0 + (t1 - t0) * i / n)
            total += math.dist((prev.X, prev.Y, prev.Z), (p.X, p.Y, p.Z))
            prev = p
        return total


def _native_nearest():
    try:
        from . import native_nearest
    except ImportError:                   # loaded raw, by file path
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import native_nearest
    return native_nearest


def closed_curve_area(curve, n: int = 512) -> float | None:
    """Area enclosed by a closed planar curve; None if not closed or non-planar."""
    if not curve.IsClosed:
        return None
    d = curve.Domain
    t0, t1 = d.T0, d.T1
    pts = [_xyz(curve.PointAt(t0 + (t1 - t0) * i / n)) for i in range(n)]
    return _native_nearest().closed_curve_area(pts)


# ---------------------------------------------------------------------------
# surfaces and solids (Rust Gauss-Legendre quadrature per NURBS knot span)
# ---------------------------------------------------------------------------

class TrimmedFaceError(ValueError):
    """Refusal when a master-less brep carries a trimmed face."""


def _nurbs_faces(geom):
    """Yield `(NurbsSurface, orientation_reversed)` for each untrimmed face of `geom`.

    Refuses any trimmed face with `TrimmedFaceError` rather than measuring its
    underlying untrimmed surface.
    """
    import rhino3dm as r3

    if isinstance(geom, r3.Extrusion):
        geom = geom.ToBrep(True)
    if hasattr(geom, "Faces"):
        faces = geom.Faces
        single = len(faces) == 1
        for idx, face in enumerate(faces):
            untrimmed = (bool(geom.IsSurface) if single
                         else bool(face.DuplicateFace(False).IsSurface))
            if not untrimmed:
                raise TrimmedFaceError(
                    f"trimmed face {idx} cannot be measured without an exact shape "
                    "(only untrimmed NURBS faces are supported by quadrature)")
            ns = face.ToNurbsSurface()
            if ns is None:
                raise ValueError(f"face {idx} has no NURBS surface form")
            yield ns, bool(face.OrientationIsReversed)
        return
    if isinstance(geom, r3.BrepFace):
        if not bool(geom.DuplicateFace(False).IsSurface):
            raise TrimmedFaceError(
                "trimmed face cannot be measured without an exact shape "
                "(only untrimmed NURBS faces are supported by quadrature)")
        ns = geom.ToNurbsSurface()
        if ns is None:
            raise ValueError("face has no NURBS surface form")
        yield ns, bool(geom.OrientationIsReversed)
        return
    if isinstance(geom, r3.Surface):
        ns = geom if isinstance(geom, r3.NurbsSurface) else geom.ToNurbsSurface()
        if ns is None:
            raise ValueError("surface has no NURBS surface form")
        yield ns, False
        return
    raise ValueError(f"unsupported geometry for NURBS quadrature: {type(geom).__name__}")


def _nurbs_mass(geom):
    """Accumulate Rust Gauss-Legendre surface area, volume and first moments."""
    nn = _native_nearest()
    area = area_err = vol = vol_err = 0.0
    a_mom = [0.0, 0.0, 0.0]
    a_mom_err = [0.0, 0.0, 0.0]
    v_mom = [0.0, 0.0, 0.0]
    v_mom_err = [0.0, 0.0, 0.0]
    for ns, rev in _nurbs_faces(geom):
        r = nn.nurbs_surface_mass(ns, orientation_reversed=rev)
        area += r[0]
        area_err += r[1]
        vol += r[2]
        vol_err += r[3]
        for k in range(3):
            a_mom[k] += r[4 + k]
            a_mom_err[k] += r[7 + k]
            v_mom[k] += r[10 + k]
            v_mom_err[k] += r[13 + k]
    return area, area_err, vol, vol_err, a_mom, a_mom_err, v_mom, v_mom_err


def surface_area_with_error(geom) -> tuple[float, float]:
    """`(area, err)` of an untrimmed NURBS brep/surface via Rust quadrature."""
    area, err = _nurbs_mass(geom)[:2]
    return area, max(err, abs(area) * 1e-14)


def solid_volume_with_error(geom) -> tuple[float, float]:
    """`(volume, err)` of a closed untrimmed NURBS brep via Rust divergence quadrature."""
    _, _, vol, err = _nurbs_mass(geom)[:4]
    return abs(vol), max(err, abs(vol) * 1e-14)


def surface_area(geom, nu: int | None = None, nv: int | None = None) -> float:
    """Total area of an untrimmed NURBS brep or surface (`nu`/`nv` unused)."""
    return surface_area_with_error(geom)[0]


def solid_volume(geom, nu: int | None = None, nv: int | None = None) -> float:
    """Volume enclosed by a closed untrimmed NURBS brep (`nu`/`nv` unused)."""
    return solid_volume_with_error(geom)[0]


# ---------------------------------------------------------------------------
# bounding boxes
# ---------------------------------------------------------------------------

def bounding_box(geom):
    """(min_pt, max_pt) as Point3d, tight on the actual geometry.

    * a Brep with an analytic master or recipe -> the OCCT shape's tight box. The display
      proxy's box sits INSIDE the true one by up to the chord tolerance (MEASURED: a
      cylinder proxy read y 2.0084..7.9916 for a true 2..8);
    * a curve -> :func:`curve_bounding_box`. rhino3dm's `GetBoundingBox` on a NURBS curve
      is the CONTROL-POINT hull, not the curve (MEASURED: y -4..6 for a true
      -0.975..1.970), and `GetTightBoundingBox` is the same hull;
    * anything else -> `GetBoundingBox`, which is exact for it (a point, a mesh-derived
      brep whose facets ARE the geometry).
    """
    import rhino3dm as r3

    if isinstance(geom, r3.Curve):
        lo, hi = curve_bounding_box(geom)
        return r3.Point3d(*lo), r3.Point3d(*hi)
    if isinstance(geom, r3.Brep):
        shape = occt_shape_of(geom)
        if shape is not None:
            try:
                lo, hi = _kernel_mods()[1].tight_bbox(shape)
                return r3.Point3d(*lo), r3.Point3d(*hi)
            except Exception:  # noqa: BLE001
                pass
    bb = geom.GetBoundingBox()
    return bb.Min, bb.Max


def curve_bounding_box(curve, samples_per_span: int = 32):
    """``((xmin, ymin, zmin), (xmax, ymax, zmax))`` of `curve` ITSELF, to machine precision.

    A coordinate's extremum is at a domain end, a knot (where a C0 kink can put a corner
    extremum), or a zero of that coordinate's derivative inside a span. Each span is
    sampled for sign changes of dC/dt and every bracket is bisected to convergence, so the
    answer is the curve's true box, not its control hull.
    """
    nc = curve if hasattr(curve, "Knots") else curve.ToNurbsCurve()
    d = nc.Domain
    t0, t1 = d.T0, d.T1
    breaks = sorted({t0, t1} | {k for k in nc.Knots.ToList() if t0 < k < t1})
    cands = list(breaks)

    def deriv(t, axis):
        v = nc.DerivativeAt(t, 1)[1]
        return (v.X, v.Y, v.Z)[axis]

    for a, b in zip(breaks, breaks[1:]):
        ts = [a + (b - a) * i / samples_per_span for i in range(samples_per_span + 1)]
        for axis in range(3):
            ds = [deriv(t, axis) for t in ts]
            for (ta, da), (tb, db) in zip(zip(ts, ds), zip(ts[1:], ds[1:])):
                if da == 0.0:
                    cands.append(ta)
                elif (da < 0.0) != (db < 0.0):
                    lo, hi, flo = ta, tb, da
                    for _ in range(80):
                        mid = 0.5 * (lo + hi)
                        fm = deriv(mid, axis)
                        if (fm < 0.0) == (flo < 0.0):
                            lo, flo = mid, fm
                        else:
                            hi = mid
                    cands.append(0.5 * (lo + hi))
    pts = [nc.PointAt(t) for t in cands]
    xs = [p.X for p in pts]
    ys = [p.Y for p in pts]
    zs = [p.Z for p in pts]
    return (min(xs), min(ys), min(zs)), (max(xs), max(ys), max(zs))


# ---------------------------------------------------------------------------
# Measure the analytic master, not the display proxy
# ---------------------------------------------------------------------------

def _kernel_mods():
    """``(kernel, occt_backend)``. Imported lazily: analysis stays importable with no
    kernel at all, and `occt_backend` only touches OCP inside its functions."""
    try:
        from . import kernel
        from .kernel import occt_backend
    except ImportError:               # loaded raw, by file path
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import kernel
        from kernel import occt_backend
    return kernel, occt_backend


def occt_shape_of(geom):
    """The exact OCCT shape behind `geom` -- its registered master, else rebuilt from its
    recipe -- or None (no master and no recipe, or the kernel is not installed).

    A solid's `.Faces` may belong to its display proxy; when an analytic master exists,
    the master is the geometry used for exact measurement.
    """
    try:
        kernel, ob = _kernel_mods()
        if not ob.available():
            return None
    except Exception:  # noqa: BLE001
        return None
    m = kernel.master_of(geom)
    if m is not None:
        return m
    recipe = kernel.recipe_of(geom)
    if not recipe:
        return None
    try:
        return ob.from_recipe(recipe)
    except Exception:  # noqa: BLE001
        return None


def is_proxy(geom):
    """True when `geom` is the DISPLAY proxy of an analytic master -- its own faces are a
    triangulation and must never be reported as the measurement."""
    try:
        return bool(_kernel_mods()[0].master_key_of(geom))
    except Exception:  # noqa: BLE001
        return False


def exact_mass(geom, solid=True):
    """`occt_backend.mass_properties` of `geom`'s exact shape, or None when it has none."""
    shape = occt_shape_of(geom)
    if shape is None:
        return None
    try:
        return _kernel_mods()[1].mass_properties(shape, solid=solid)
    except Exception:  # noqa: BLE001
        return None


def is_closed_solid(geom):
    """Is `geom` a closed solid? Asked of the exact shape when there is one (airtightness
    measured by OCCT), else of rhino3dm's `IsSolid`."""
    shape = occt_shape_of(geom)
    if shape is not None:
        try:
            return bool(_kernel_mods()[1].is_airtight(shape))
        except Exception:  # noqa: BLE001
            pass
    return bool(getattr(geom, "IsSolid", False))


# ---------------------------------------------------------------------------
# Centroids, radius of curvature, and angles
# ---------------------------------------------------------------------------

def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0])


def _norm(a):
    return math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2])


def _xyz(p):
    return (p.X, p.Y, p.Z) if hasattr(p, "X") else tuple(float(c) for c in p)


def angle_between(u, v):
    """The angle between two direction vectors, in DEGREES, 0..180.

    Computed in required Rust (`atan2(|u x v|, u . v)`); raises ValueError for a
    zero-length direction.
    """
    return _native_nearest().angle_between(_xyz(u), _xyz(v))


def curve_plane(curve, samples=64):
    """``(origin, unit_normal)`` of a PLANAR curve, or None if it is not planar."""
    try:
        if not curve.IsPlanar():
            return None
    except Exception:  # noqa: BLE001
        pass
    d = curve.Domain
    pts = [_xyz(curve.PointAt(d.T0 + (d.T1 - d.T0) * i / samples))
           for i in range(samples)]
    return _native_nearest().curve_plane(pts)


def planar_curve_area_centroid(curve):
    """Exact area centroid of the region a closed planar curve bounds, or None.

    Computed in required Rust (`native_nearest.planar_area_centroid`); missing library
    raises NativeNearestError with no Python fallback.
    """
    return _native_nearest().planar_area_centroid(curve)


def grid_centroid(geom, solid):
    """``(mass, mass_err, centroid, centroid_err)`` for untrimmed NURBS with no exact shape."""
    try:
        area, area_err, vol, vol_err, a_mom, a_err, v_mom, v_err = _nurbs_mass(geom)
    except TrimmedFaceError:
        return None
    signed = vol if solid else area
    mass = abs(signed)
    if mass <= 0.0:
        return None
    m_err = max(vol_err if solid else area_err, mass * 1e-14)
    mom = v_mom if solid else a_mom
    mom_err = v_err if solid else a_err
    c = tuple(mom[k] / signed for k in range(3))
    size = mass ** (1.0 / (3.0 if solid else 2.0))
    c_err = tuple(max((mom_err[k] + abs(c[k]) * m_err) / mass, size * 1e-12) for k in range(3))
    return mass, m_err, c, c_err


def exact_centroid(geom, solid):
    """``(mass, mass_err, centroid, centroid_err)`` from `geom`'s exact OCCT shape, or
    None when it has none (then the caller decides between the grid and a refusal)."""
    mp = exact_mass(geom, solid=solid)
    if mp is None:
        return None
    key = "volume" if solid else "area"
    return (mp[key], mp[key + "_err"], mp[key + "_centroid"],
            mp.get(key + "_centroid_err") or (mp[key + "_err"],) * 3)


def combine_centroids(parts):
    """The cumulative centroid of ``[(mass, mass_err, centroid, centroid_err)]``.

    Computed in required Rust with first-order error propagation.
    Returns ``(M, M_err, C, C_err)`` or None when total mass is not positive.
    """
    return _native_nearest().combine_centroids(parts)


def curvature_radius(curve, t):
    """``(radius, center)`` of the osculating circle of `curve` at parameter `t`.

    `radius` is ``math.inf`` (and `center` None) where the curve is straight. An arc or
    circle answers from its OWN radius (`TryGetArc` -- `IsCircle()` is False for an arc,
    MEASURED), so a drawn R5 reads 5 exactly; anything else from `CurvatureAt`, the
    analytic curvature vector (magnitude 1/r, pointing at the centre).
    """
    p = _xyz(curve.PointAt(t))
    try:
        if curve.IsLinear():
            return math.inf, None
    except Exception:  # noqa: BLE001
        pass
    try:
        arc = curve.TryGetArc()
    except Exception:  # noqa: BLE001
        arc = None
    if arc is not None and arc.IsValid:
        return float(arc.Radius), _xyz(arc.Center)
    k = _xyz(curve.CurvatureAt(t))
    mag = _norm(k)
    # a curvature this small is a radius past 1e12 model units: straight, honestly
    if mag <= 1e-12:
        return math.inf, None
    r = 1.0 / mag
    return r, tuple(p[i] + k[i] * r * r for i in range(3))
